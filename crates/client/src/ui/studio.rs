//! The clip editor: a stage, a transport bar, a timeline and an inspector for what is selected.

use super::controls::button;
use super::motion::slide;
use super::timeline::{
    self, Backdrop, LAST_FRAME, LaneKind, Placement, Selected, Timeline, precise,
};
use super::{App, Message, Tab, blocking, clips, library, style};
use crate::desktop::{self, FileKind};
use crate::studio::creative::{BackgroundAudio, ImageOverlay, Overlay, TextOverlay};
use crate::studio::edit::{Draft, History};
use crate::studio::framing::{self, Aspect, Export, Framing, Layout, Quality};
use crate::studio::playback::{PreviewPlayer, PreviewState};
use crate::studio::{Extra, Project, TimelineClip, WAVEFORM_HEIGHT, WAVEFORM_WIDTH};
use iced::advanced::widget::operation::{Outcome, Scrollable};
use iced::advanced::widget::{Id, Operation};
use iced::widget::image::Handle;
use iced::widget::scrollable::{Direction, Scrollbar};
use iced::widget::tooltip::Position;
use iced::widget::{column, container, image, row, space, stack, text};
use iced::{Alignment, Element, Length, Point, Rectangle, Task, Vector};
use std::collections::{HashMap, HashSet};
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

const INSPECTOR: f32 = 272.0;
const HEADS: f32 = 118.0;
/// How long the pointer rests before the exact frame at a trimmed edge is decoded.
const REST: Duration = Duration::from_millis(150);
const LANES: &str = "studio-lanes";
/// Height of the line that says what can be dropped on the timeline.
const HINT: f32 = 24.0;
const STAGE: &str = "studio-stage";
/// How long a cut can be taken back with one press.
const REGRET: Duration = Duration::from_secs(5);
/// Rendering waits this long after an edit, because another one often follows.
const SETTLE: Duration = Duration::from_millis(900);
/// Clips whose film and sound stay in memory: a few megabytes each.
const LOADED: usize = 12;

/// The film and the sound of another video on the timeline.
pub(super) type Footage = (Vec<Handle>, Vec<f32>);

/// Where the stage is on the window, and the timeline with how far it is scrolled.
#[derive(Debug, Clone, Default)]
pub(super) struct Places {
    stage: Option<Rectangle>,
    lanes: Option<(Rectangle, f32)>,
}

impl Operation<Places> for Places {
    fn traverse(&mut self, operate: &mut dyn FnMut(&mut dyn Operation<Places>)) {
        operate(self);
    }

    fn container(&mut self, id: Option<&Id>, bounds: Rectangle) {
        if id == Some(&Id::new(STAGE)) {
            self.stage = Some(bounds);
        }
    }

    fn scrollable(
        &mut self,
        id: Option<&Id>,
        bounds: Rectangle,
        _: Rectangle,
        translation: Vector,
        _: &mut dyn Scrollable,
    ) {
        if id == Some(&Id::new(LANES)) {
            self.lanes = Some((bounds, translation.x));
        }
    }

    fn finish(&self) -> Outcome<Places> {
        Outcome::Some(self.clone())
    }
}

/// Files that are held over Studio.
#[derive(Debug, Clone, PartialEq)]
pub(super) struct Over {
    usable: bool,
    /// Where on the timeline they would go.
    time: Option<u64>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum Adding {
    Video,
    Text,
    Picture,
    Music,
}

/// A change to whatever is selected.
#[derive(Debug, Clone, PartialEq)]
pub(super) enum Change {
    Text(String),
    /// Height of a title in thousandths of the video's height.
    TextSize(u16),
    Width(u16),
    Opacity(u8),
    Volume(u8),
    FadeIn(u64),
    FadeOut(u64),
    /// Zoom and position of the picture in another shape.
    Zoom(u16),
    Across(u16),
    Down(u16),
}

/// Film frames, the loudness of each sound track, and why a loudness is missing.
pub(super) type Media = (Vec<Handle>, Vec<(u32, Vec<f32>)>, Option<String>);

/// A project, its first frame, the size of the clip it belongs to, and what to say about it.
pub(super) type Opened = (
    Project,
    Option<Result<library::Preview, String>>,
    Option<(u32, u32)>,
    Option<String>,
);
/// A clip with its film and the loudness of each sound track.
pub(super) type Loaded = (PathBuf, (Vec<Handle>, Vec<(u32, Vec<f32>)>));

#[derive(Clone, Copy, PartialEq, Eq)]
pub(super) enum SaveBarrier {
    Written,
    Finished,
}

type AfterSave = (
    SaveBarrier,
    Box<dyn FnOnce(&mut App) -> Task<Message> + Send>,
);

/// A running export. It outlives the clip it came from, so the app keeps it.
pub(super) struct ExportJob {
    id: u64,
    pub(super) media: PathBuf,
    pub(super) progress: Arc<Mutex<u32>>,
    /// Stops it.
    cancel: Arc<AtomicBool>,
}

impl ExportJob {
    pub(super) fn cancel(&self) {
        self.cancel.store(true, Ordering::Relaxed);
    }

    pub(super) fn cancelled(&self) -> bool {
        self.cancel.load(Ordering::Relaxed)
    }
}

/// Everything Studio keeps while a clip is open.
pub(super) struct Studio {
    pub project: Option<Project>,
    pub loading: bool,
    pub selected: Selected,
    /// More that moves, and goes, together with what is selected.
    also: Vec<Selected>,
    /// What the project would become if the pointer let go now.
    pub draft: Option<Box<Draft>>,
    /// Counts drags that were kept, with the order that the last one gave the parts.
    landed: (u64, Vec<usize>),
    pub playhead: u64,
    pub zoom: f32,
    /// How far the timeline is scrolled to the side.
    scrolled: f32,
    /// The source frame under the playhead.
    pub preview: Option<Result<library::Preview, String>>,
    pub film: Vec<Handle>,
    pub waves: Vec<(u32, Vec<f32>)>,
    pub media_error: Option<String>,
    /// The film and the sound of other videos, empty while they load.
    extras: HashMap<PathBuf, Footage>,
    /// Other videos that are not where they were.
    missing: HashSet<PathBuf>,
    /// Width and height of the clip that was opened.
    size: Option<(u32, u32)>,
    pub over: Option<Over>,
    /// A start (or an end) that is being typed.
    typed: Option<(bool, String)>,
    /// What was just cut away, and since when.
    cut: Option<(String, Instant)>,
    /// Playback that is ready before it is asked for.
    ready: Option<PathBuf>,
    /// Whether to play as soon as playback is ready.
    wanted: bool,
    pub pictures: HashMap<PathBuf, (Handle, u32, u32)>,
    pub music_ns: Option<u64>,
    /// Counts opened clips, and frames asked for, to ignore results that come too late.
    opened: u64,
    generation: u64,
    seeking: bool,
    pub player: Option<PreviewPlayer>,
    pub player_status: Option<crate::studio::playback::PreviewStatus>,
    player_generation: u64,
    pub preparing: bool,
    prepare_again: bool,
    history: History<(Selected, std::mem::Discriminant<Change>)>,
    /// The project last written successfully, and the single write in flight.
    kept: Option<Project>,
    saving: Option<Project>,
    after_save: Option<AfterSave>,
    quitting: bool,
    pub(super) trashing: bool,
    pub save_started: Instant,
    save_error: Option<String>,
    pub progress: Option<Arc<Mutex<u32>>>,
    exported: Option<PathBuf>,
    /// Stops the playback that is being prepared.
    preview_cancel: Arc<AtomicBool>,
    /// Whether the inspector shows the shape and size instead of what is selected.
    pub format_open: bool,
}

impl Default for Studio {
    fn default() -> Self {
        Self {
            project: None,
            loading: false,
            selected: Selected::Part(0),
            also: Vec::new(),
            draft: None,
            landed: (0, Vec::new()),
            playhead: 0,
            zoom: 1.0,
            scrolled: 0.0,
            preview: None,
            film: Vec::new(),
            waves: Vec::new(),
            media_error: None,
            extras: HashMap::new(),
            missing: HashSet::new(),
            size: None,
            over: None,
            typed: None,
            cut: None,
            ready: None,
            wanted: false,
            pictures: HashMap::new(),
            music_ns: None,
            opened: 0,
            generation: 0,
            seeking: false,
            player: None,
            player_status: None,
            player_generation: 0,
            preparing: false,
            prepare_again: false,
            history: History::default(),
            kept: None,
            saving: None,
            after_save: None,
            quitting: false,
            trashing: false,
            save_started: Instant::now(),
            save_error: None,
            progress: None,
            exported: None,
            preview_cancel: Arc::default(),
            format_open: false,
        }
    }
}

impl Studio {
    /// The project as it looks right now, also in the middle of a drag.
    fn shown(&self) -> Option<&Project> {
        match &self.draft {
            Some(draft) => Some(&draft.project),
            None => self.project.as_ref(),
        }
    }

    fn duration(&self) -> u64 {
        self.shown().map_or(0, Project::timeline_duration_ns)
    }

    /// The selected thing, by its place in what is shown.
    fn selected(&self) -> Selected {
        self.draft
            .as_ref()
            .and_then(|draft| draft.selected.first().copied())
            .unwrap_or(self.selected)
    }

    /// Keep the playhead on the picture it shows when a part is trimmed, or at the cut if that
    /// picture is gone.
    fn follow_trim(&mut self, after: &Project, index: usize) {
        let clips = self.project.as_ref().map(|project| &project.clips);
        let (Some(before), Some(after)) = (
            clips.and_then(|clips| clips.get(index)),
            after.clips.get(index),
        ) else {
            return;
        };
        if let Some(offset) = self.playhead.checked_sub(before.position_ns)
            && offset < before.length_ns()
        {
            let last = after.source_out_ns.saturating_sub(LAST_FRAME);
            let kept = (before.source_in_ns + offset)
                .clamp(after.source_in_ns, last.max(after.source_in_ns));
            self.playhead = after.position_ns + kept - after.source_in_ns;
        }
    }

    /// The nearest picture of the film strip, until the exact frame is decoded.
    fn rough(&self, clip: &TimelineClip, source_ns: u64) -> Option<library::Preview> {
        // The strip is cut to 16:9. Of any other video it shows too little, and in another shape
        // the picture would jump between two crops. The last exact frame stays instead.
        let framed = self.shown()?.framing.is_some();
        if !framing::is_wide(self.video()) || framed && clip.extra.is_some() {
            return None;
        }
        let film = match &clip.extra {
            None => &self.film,
            Some(extra) => &self.extras.get(&extra.path)?.0,
        };
        let place = source_ns as f64 / self.project.as_ref()?.source(clip).1.max(1) as f64;
        let index = (place * film.len() as f64) as usize;
        Some(library::Preview {
            image: film.get(index.min(film.len().checked_sub(1)?))?.clone(),
            info: String::new(),
            seconds: None,
            size: None,
        })
    }

    /// The part whose edge is being dragged.
    fn trimmed(&self) -> Option<&TimelineClip> {
        let draft = self.draft.as_ref()?;
        match draft.selected.first()? {
            Selected::Part(index) => draft.project.clips.get(*index),
            _ => None,
        }
    }

    /// The part under the playhead and the source time shown there.
    fn part(&self) -> Option<(usize, u64)> {
        let clips = &self.shown()?.clips;
        clips.iter().enumerate().find_map(|(index, clip)| {
            let offset = self.playhead.checked_sub(clip.position_ns)?;
            let source = clip.source_in_ns + offset;
            (source < clip.source_out_ns).then_some((index, source))
        })
    }

    /// Width and height of the video itself.
    fn video(&self) -> (u32, u32) {
        self.size.unwrap_or((1920, 1080))
    }

    /// The finished video at its full size: how it is cut out of the clip.
    fn frame(&self) -> Layout {
        let framing = self.shown().and_then(|project| project.framing);
        framing::layout(self.video(), framing, None)
    }

    pub fn stop(&mut self) {
        self.player_generation += 1;
        self.prepare_again = false;
        self.wanted = false;
        // Nobody will watch what is being prepared.
        self.preview_cancel.store(true, Ordering::Relaxed);
        if let Some(path) = self.ready.take() {
            let _ = std::fs::remove_file(path);
        }
        if let Some(player) = self.player.take() {
            player.stop();
        }
        self.player_status = None;
    }

    pub(super) fn close(&mut self) {
        self.stop();
        self.project = None;
        self.kept = None;
        self.opened += 1;
    }

    pub(super) fn finishing_save(&self) -> bool {
        self.after_save.is_some() || self.quitting || self.trashing
    }

    /// Nothing new is started while the last work is being finished.
    pub(super) fn quit_when_done(&mut self) {
        self.after_save = None;
        self.quitting = true;
    }

    pub(super) fn defer_quit(&mut self) -> bool {
        if self.saving.is_none() && !self.trashing {
            return false;
        }
        self.after_save = None;
        self.quitting = true;
        true
    }

    /// Whether edits or an export need another look soon.
    pub fn waiting(&self) -> bool {
        self.progress.is_some()
            || self.cut.is_some()
            || self.saving.is_some()
            || (self.project.is_some() && self.kept != self.project)
    }

    /// A cut can still be undone later, but it is no longer offered.
    pub fn forget_cut(&mut self, now: Instant) {
        self.cut
            .take_if(|(_, since)| now.saturating_duration_since(*since) > REGRET);
    }

    pub fn unsaved(&self) -> Option<Project> {
        self.project
            .as_ref()
            .filter(|project| self.kept.as_ref() != Some(project))
            .cloned()
    }
}

/// Whether nothing was added to the clip that was opened.
fn only_clip(project: &Project) -> bool {
    let creative = &project.creative;
    creative.overlays.is_empty()
        && creative.background_audio.is_none()
        && project.clips.iter().all(|clip| clip.extra.is_none())
}

/// Open a clip with its saved edits.
fn open_clip(path: PathBuf) -> Result<Opened, String> {
    let duration = library::duration_ns(&path)?;
    let (project, note) = Project::open_or_create(path.clone(), duration)?;
    // Another video may be missing, which must not close the whole project.
    let preview = project
        .timeline_to_source(0)
        .map(|(path, seek)| library::preview_at(path, seek));
    let size = match &preview {
        Some(Ok(preview)) if project.clips[0].extra.is_none() => preview.size,
        _ => library::preview_at(&path, 0)?.size,
    };
    Ok((project, preview, size, note))
}

/// Load the film and the sound of another video.
fn load_footage(extra: &Extra) -> Result<Footage, String> {
    let film = library::filmstrip(&extra.path, extra.duration_ns)?;
    let Some(stream) = extra.sound else {
        return Ok((film, Vec::new()));
    };
    let alone = Project::of_track(extra.path.clone(), extra.duration_ns, stream);
    // A video too long for a drawn sound can still be used.
    let peaks = crate::studio::waveform(&alone)
        .ok()
        .flatten()
        .map(|pixels| timeline::peaks(&pixels, WAVEFORM_WIDTH as usize, WAVEFORM_HEIGHT as usize));
    Ok((film, peaks.unwrap_or_default()))
}

/// A time as people type it: seconds, minutes and seconds, or hours too.
fn typed_time(words: &str) -> Option<u64> {
    let words = words.trim().replace(',', ".");
    let mut seconds = 0.0;
    let parts: Vec<_> = words.split(':').collect();
    if parts.len() > 3 {
        return None;
    }
    for part in parts {
        let number = part.trim();
        if number.is_empty() || !number.chars().all(|c| c.is_ascii_digit() || c == '.') {
            return None;
        }
        seconds = seconds * 60.0 + number.parse::<f64>().ok()?;
    }
    (seconds < 1e9).then_some((seconds * 1e9).round() as u64)
}

/// Load what the timeline draws. Only key frames are decoded, so long clips stay quick.
fn load_media(project: &Project) -> Result<Media, String> {
    let film = library::filmstrip(&project.media, project.duration_ns)?;
    let mut waves = Vec::new();
    for track in project.audio_tracks.iter().take(4) {
        let mut alone = project.clone();
        alone.master_volume = 100;
        alone
            .audio_tracks
            .retain(|other| other.stream == track.stream);
        for track in &mut alone.audio_tracks {
            (track.muted, track.volume) = (false, 100);
        }
        match crate::studio::waveform(&alone) {
            Ok(Some(pixels)) => waves.push((
                track.stream,
                timeline::peaks(&pixels, WAVEFORM_WIDTH as usize, WAVEFORM_HEIGHT as usize),
            )),
            Ok(None) => {}
            Err(error) => return Ok((film, waves, Some(error))),
        }
    }
    Ok((film, waves, None))
}

fn file_name(path: &std::path::Path) -> std::borrow::Cow<'_, str> {
    path.file_name().unwrap_or_default().to_string_lossy()
}

fn load_picture(path: PathBuf) -> Task<Message> {
    let file = path.clone();
    blocking(
        move || library::picture(&file),
        move |result| Message::StudioPicture(path, result),
    )
}

impl App {
    /// Write Studio edits in the background if there are any.
    pub(super) fn keep_project(&mut self) -> Task<Message> {
        if self.studio.saving.is_some() || self.studio.trashing {
            return Task::none();
        }
        let Some(project) = self.studio.unsaved() else {
            return Task::none();
        };
        self.studio.saving = Some(project.clone());
        self.studio.save_started = Instant::now();
        blocking(move || project.save(), Message::StudioSaved)
    }

    /// Wait for the write before a clip operation, and flush edits if the operation keeps them.
    pub(super) fn after_project_write(
        &mut self,
        barrier: SaveBarrier,
        action: impl FnOnce(&mut App) -> Task<Message> + Send + 'static,
    ) -> Task<Message> {
        if self.studio.finishing_save() {
            return Task::none();
        }
        if self.studio.saving.is_none()
            && (barrier == SaveBarrier::Finished || self.studio.project == self.studio.kept)
        {
            return action(self);
        }
        self.studio.after_save = Some((barrier, Box::new(action)));
        self.keep_project()
    }

    /// Apply an edit that can be undone, then show its result.
    fn edit_project(
        &mut self,
        edit: impl FnOnce(&mut Project) -> Result<Selected, String>,
    ) -> Task<Message> {
        let exporting = self.studio.progress.is_some();
        let Some(previous) = self.studio.project.clone().filter(|_| !exporting) else {
            return Task::none();
        };
        let mut project = previous.clone();
        match edit(&mut project) {
            Ok(selected) => {
                if project == previous {
                    return Task::none();
                }
                self.studio.history.remember(previous);
                self.show_project(project, selected)
            }
            Err(error) => {
                self.notice = error;
                Task::none()
            }
        }
    }

    fn show_project(&mut self, project: Project, selected: Selected) -> Task<Message> {
        let studio = &mut self.studio;
        let creative = &project.creative;
        studio.also.clear();
        studio.selected = match selected {
            Selected::Overlay(index) if index < creative.overlays.len() => selected,
            Selected::Music if creative.background_audio.is_some() => selected,
            Selected::Sound(_) => selected,
            Selected::Part(index) => Selected::Part(index.min(project.clips.len() - 1)),
            _ => Selected::Part(0),
        };
        studio.playhead = studio
            .playhead
            .min(project.timeline_duration_ns().saturating_sub(LAST_FRAME));
        studio.typed = None;
        studio.cut = None;
        studio.project = Some(project);
        studio.stop();
        let tasks = [
            self.load_extras(),
            self.prepare_early(),
            self.update_studio(Message::StudioSeekReleased),
        ];
        Task::batch(tasks)
    }

    /// Load other videos on the timeline that were not seen before.
    fn load_extras(&mut self) -> Task<Message> {
        let Some(project) = &self.studio.project else {
            return Task::none();
        };
        let mut tasks = Vec::new();
        for extra in project.extras() {
            if !self.studio.extras.contains_key(&extra.path) {
                self.studio
                    .extras
                    .insert(extra.path.clone(), Footage::default());
                let (path, extra) = (extra.path.clone(), extra.clone());
                tasks.push(blocking(
                    move || load_footage(&extra),
                    move |result| Message::StudioExtra(path, result),
                ));
            }
        }
        Task::batch(tasks)
    }

    /// Get playback ready once the project rests, if clips are to stay loaded.
    fn prepare_early(&self) -> Task<Message> {
        if !self.prefs.behavior.keep_loaded {
            return Task::none();
        }
        let generation = self.studio.player_generation;
        Task::perform(async { tokio::time::sleep(SETTLE).await }, move |()| {
            Message::StudioReady(generation)
        })
    }

    /// Offer to take a cut back for a moment, if one was made.
    fn regret(&mut self, before: Option<Project>) {
        let length =
            |project: &Project| -> u64 { project.clips.iter().map(TimelineClip::length_ns).sum() };
        if let (Some(before), Some(after)) = (before, &self.studio.project) {
            let cut = length(&before).saturating_sub(length(after));
            if cut > 0 {
                let words = format!("Cut {}", precise(cut as f64 / 1e9));
                self.studio.cut = Some((words, Instant::now()));
            }
        }
    }

    /// Whether files that are held over the window could be used.
    pub(super) fn takes_files(&self) -> bool {
        self.tab == Tab::Studio && self.studio.project.is_some() && self.studio.progress.is_none()
    }

    /// Use files at a time of the timeline, or at a place on the video.
    fn add_files(
        &mut self,
        files: Vec<PathBuf>,
        time: Option<u64>,
        place: Option<(u16, u16)>,
    ) -> Task<Message> {
        let mut tasks = Vec::new();
        let opened = self.studio.opened;
        for path in files {
            match FileKind::of(&path) {
                Some(FileKind::Video) => {
                    let at = time.unwrap_or(self.studio.playhead);
                    tasks.push(blocking(
                        move || {
                            let duration = library::duration_ns(&path)?;
                            Extra::open(path, duration)
                        },
                        move |result| Message::StudioVideo(opened, at, result),
                    ));
                }
                Some(FileKind::Picture) => {
                    let at = time.unwrap_or(self.studio.playhead);
                    tasks.push(self.add_picture(path, at, place.unwrap_or((500, 500))));
                }
                Some(FileKind::Music) => tasks.push(self.update_studio(Message::StudioPicked(
                    opened,
                    Adding::Music,
                    Ok(Some(path)),
                ))),
                None => {
                    let name = path.file_name().unwrap_or_default().to_string_lossy();
                    self.notice =
                        format!("Lith cannot use {name}. Drop a video, a picture or music.");
                }
            }
        }
        Task::batch(tasks)
    }

    /// Ask where the stage and the timeline are, to know what a point on the window means.
    fn find_places(
        &self,
        dropped: bool,
        files: Vec<PathBuf>,
        point: Option<Point>,
    ) -> Task<Message> {
        // Without a point nothing contains it, and files go to the playhead.
        let point = point.unwrap_or(Point::new(-1.0, -1.0));
        let opened = self.studio.opened;
        iced::advanced::widget::operate(Places::default())
            .map(move |places| Message::FilesAt(opened, dropped, files.clone(), point, places))
    }

    fn add_picture(&mut self, path: PathBuf, at: u64, (x, y): (u16, u16)) -> Task<Message> {
        let picture = path.clone();
        let edit = self.edit_project(|project| {
            let end = project.timeline_duration_ns();
            let start = at.min(end.saturating_sub(1_000_000_000));
            project.creative.overlays.push(Overlay::Image(ImageOverlay {
                path,
                start_ns: start,
                end_ns: (start + 3_000_000_000).min(end),
                x,
                y,
                width: 2_500,
                opacity: 100,
            }));
            let index = project.creative.overlays.len() - 1;
            project.validate()?;
            Ok(Selected::Overlay(index))
        });
        Task::batch([edit, load_picture(picture)])
    }

    fn play_file(&mut self, path: PathBuf) {
        let player = PreviewPlayer::open(path);
        player.seek(Duration::from_nanos(self.studio.playhead));
        player.play();
        self.studio.wanted = false;
        self.studio.player_status = Some(player.poll());
        self.studio.player = Some(player);
    }

    /// Render the timeline with everything on it, so that it can be played.
    fn prepare_playback(&mut self) -> Task<Message> {
        let studio = &mut self.studio;
        if studio.quitting {
            return Task::none();
        }
        if studio.preparing {
            studio.prepare_again = true;
            return Task::none();
        }
        let Some(project) = studio.project.clone() else {
            return Task::none();
        };
        studio.prepare_again = false;
        studio.preparing = true;
        self.preview_renders += 1;
        let (opened, generation) = (studio.opened, studio.player_generation);
        let cancel = Arc::new(AtomicBool::new(false));
        studio.preview_cancel = cancel.clone();
        let cache_dir = std::env::temp_dir().join(format!("lith-preview-{}", std::process::id()));
        blocking(
            move || crate::studio::render_preview(&project, &cache_dir, &cancel),
            move |result| Message::StudioPreviewRendered(opened, generation, result),
        )
    }

    pub(super) fn update_studio(&mut self, message: Message) -> Task<Message> {
        match message {
            Message::EditClip(path) if !self.acting && !self.loading && !self.studio.loading => {
                return self.after_project_write(SaveBarrier::Written, move |app| {
                    app.studio.stop();
                    // Results that belong to the last clip must not arrive in this one.
                    app.studio = Studio {
                        loading: true,
                        opened: app.studio.opened + 1,
                        generation: app.studio.generation + 1,
                        player_generation: app.studio.player_generation,
                        ..Studio::default()
                    };
                    app.show_tab(Tab::Studio);
                    blocking(move || open_clip(path), Message::ProjectLoaded)
                });
            }
            Message::ProjectLoaded(result) => {
                self.studio.loading = false;
                match result {
                    Ok((project, preview, size, note)) => {
                        if let Some(note) = note {
                            self.notice = note;
                        }
                        let source = project.clone();
                        let opened = self.studio.opened;
                        let mut tasks = Vec::new();
                        let loaded = self.loaded.iter().find(|(path, _)| *path == project.media);
                        if let Some((_, (film, waves))) = loaded {
                            self.studio.film = film.clone();
                            self.studio.waves = waves.clone();
                        } else {
                            tasks.push(blocking(
                                move || load_media(&source),
                                move |result| Message::StudioMedia(opened, result),
                            ));
                        }
                        for overlay in &project.creative.overlays {
                            if let Overlay::Image(image) = overlay {
                                tasks.push(load_picture(image.path.clone()));
                            }
                        }
                        if let Some(audio) = &project.creative.background_audio {
                            let path = audio.path.clone();
                            tasks.push(blocking(
                                move || library::duration_ns(&path),
                                move |result| Message::StudioMusic(opened, None, result),
                            ));
                        }
                        let exporting = self.export.as_ref();
                        self.studio.progress = exporting
                            .filter(|job| job.media == project.media)
                            .map(|job| job.progress.clone());
                        self.studio.kept = Some(project.clone());
                        self.studio.project = Some(project);
                        self.studio.preview = preview;
                        self.studio.size = size;
                        tasks.extend([self.load_extras(), self.prepare_early()]);
                        return Task::batch(tasks);
                    }
                    Err(error) => self.notice = format!("Could not open this clip: {error}"),
                }
            }
            Message::StudioMedia(opened, result) if opened == self.studio.opened => match result {
                Ok((film, waves, error)) => {
                    if self.prefs.behavior.keep_loaded
                        && error.is_none()
                        && let Some(project) = &self.studio.project
                    {
                        let media = (film.clone(), waves.clone());
                        self.loaded.push_back((project.media.clone(), media));
                        if self.loaded.len() > LOADED {
                            self.loaded.pop_front();
                        }
                    }
                    self.studio.film = film;
                    self.studio.waves = waves;
                    self.studio.media_error = error;
                }
                Err(error) => self.studio.media_error = Some(error),
            },
            Message::StudioPicture(path, result) => match result {
                Ok(picture) => {
                    self.studio.pictures.insert(path, picture);
                }
                Err(error) => self.notice = format!("Could not show the picture: {error}"),
            },
            Message::StudioScrub(time, select) => {
                let last = self.studio.duration().saturating_sub(LAST_FRAME);
                self.studio.playhead = time.min(last);
                self.studio.seeking = true;
                if let Some(selected) = select {
                    self.studio.format_open = false;
                    self.studio.also.clear();
                    self.studio.selected = selected;
                }
            }
            Message::StudioSelect(selected) => {
                self.studio.format_open = false;
                self.studio.also.clear();
                self.studio.typed = None;
                self.studio.selected = selected;
            }
            Message::StudioAlso(target) => {
                let studio = &mut self.studio;
                studio.format_open = false;
                if let Some(index) = studio.also.iter().position(|other| *other == target) {
                    studio.also.remove(index);
                } else if studio.selected != target {
                    // Sound has no place of its own that could move.
                    if !matches!(studio.selected, Selected::Sound(_)) {
                        studio.also.push(studio.selected);
                    }
                    studio.selected = target;
                } else if let Some(other) = studio.also.pop() {
                    studio.selected = other;
                }
            }
            Message::StudioClick(selected, time) => {
                self.studio.format_open = false;
                self.studio.also.clear();
                self.studio.typed = None;
                self.studio.selected = selected;
                if matches!(selected, Selected::Part(_)) {
                    let last = self.studio.duration().saturating_sub(LAST_FRAME);
                    self.studio.playhead = time.min(last);
                    return self.update_studio(Message::StudioSeekReleased);
                }
            }
            Message::StudioDrag(draft) if self.studio.progress.is_none() => {
                let studio = &mut self.studio;
                let frame =
                    |draft: &Option<Box<Draft>>| draft.as_ref().and_then(|draft| draft.frame);
                let before = frame(&studio.draft);
                studio.draft = draft;
                match frame(&studio.draft) {
                    Some(source) if before != Some(source) => {
                        if studio.player.is_some() || studio.preparing {
                            // The prepared video would hide the frame at the edge.
                            studio.stop();
                        }
                        studio.generation += 1;
                        let rough = studio.trimmed().and_then(|clip| studio.rough(clip, source));
                        if let Some(rough) = rough {
                            studio.preview = Some(Ok(rough));
                        }
                        let generation = studio.generation;
                        return Task::perform(
                            async { tokio::time::sleep(REST).await },
                            move |()| Message::StudioRest(generation, source),
                        );
                    }
                    None if before.is_some() => {
                        return self.update_studio(Message::StudioSeekReleased);
                    }
                    _ => {}
                }
            }
            Message::StudioRest(generation, source) if generation == self.studio.generation => {
                if let (Some(clip), Some(project)) = (self.studio.trimmed(), &self.studio.project) {
                    let path = project.source(clip).0.to_path_buf();
                    return blocking(
                        move || library::preview_at(&path, source),
                        move |result| Message::StudioPreviewed(generation, result),
                    );
                }
            }
            Message::StudioDrop => {
                let Some(draft) = self.studio.draft.take() else {
                    return Task::none();
                };
                let Draft {
                    project,
                    mut selected,
                    order,
                    frame,
                    ..
                } = *draft;
                if self.studio.progress.is_some() || self.studio.project.as_ref() == Some(&project)
                {
                    // Nothing changed, so show the playhead's own frame again.
                    return if frame.is_some() {
                        self.update_studio(Message::StudioSeekReleased)
                    } else {
                        Task::none()
                    };
                }
                if let (Some(_), Some(Selected::Part(index))) = (frame, selected.first()) {
                    self.studio.follow_trim(&project, *index);
                }
                let before = self.studio.project.clone();
                self.studio.landed = (self.studio.landed.0 + 1, order);
                let first = selected.remove(0);
                let shown = self.edit_project(|edited| {
                    *edited = project;
                    Ok(first)
                });
                self.studio.also = selected;
                if frame.is_some() {
                    self.regret(before);
                }
                return shown;
            }
            Message::FilesOver(files, point) if self.takes_files() => {
                return self.find_places(false, files, point);
            }
            Message::FilesLeft => self.studio.over = None,
            Message::FilesDropped(files, point) => {
                self.studio.over = None;
                if !self.takes_files() {
                    self.notice = "Open a clip in Studio first, then drop files on it.".into();
                    return Task::none();
                }
                return self.find_places(true, files, point);
            }
            Message::FilesAt(opened, dropped, files, point, places)
                if opened == self.studio.opened && self.takes_files() =>
            {
                let Some(project) = &self.studio.project else {
                    return Task::none();
                };
                let mut time = None;
                let mut place = None;
                if let Some((bounds, scrolled)) = places.lanes
                    && bounds.contains(point)
                {
                    let width = bounds.width * self.studio.zoom;
                    let x = point.x - bounds.x + scrolled;
                    time = Some(timeline::time_at(project, x, width));
                } else if let Some(bounds) = places.stage
                    && bounds.contains(point)
                {
                    let video = timeline::picture_area(bounds.size(), self.studio.frame().size);
                    let part = |at: f32, length: f32| {
                        // The pointer holds the middle of a picture, a quarter of the video wide.
                        ((at / length - 0.125).clamp(0.0, 0.75) * 10_000.0) as u16
                    };
                    place = Some((
                        part(point.x - bounds.x - video.x, video.width),
                        part(point.y - bounds.y - video.y, video.height),
                    ));
                }
                if dropped {
                    self.studio.over = None;
                    return self.add_files(files, time, place);
                }
                let first = files.iter().find_map(|path| FileKind::of(path));
                // The line is where a video really goes in, and where a picture starts.
                let time = time.or(Some(self.studio.playhead)).map(|at| match first {
                    Some(FileKind::Video) if project.magnet => {
                        crate::studio::edit::slot(project, 0, at).1
                    }
                    Some(FileKind::Music) => 0,
                    _ => at,
                });
                self.studio.over = Some(Over {
                    usable: first.is_some(),
                    time: time.filter(|_| first.is_some()),
                });
            }
            Message::StudioVideo(opened, at, result) if opened == self.studio.opened => {
                match result {
                    Ok(extra) => {
                        let same = |one: &std::path::Path, two: &std::path::Path| {
                            std::fs::canonicalize(one).is_ok_and(|one| {
                                std::fs::canonicalize(two).is_ok_and(|two| one == two)
                            })
                        };
                        let mut start = None;
                        let shown = self.edit_project(|project| {
                            let extra = (!same(&extra.path, &project.media)).then_some(extra);
                            let index = crate::studio::edit::insert(project, extra, at)?;
                            start = Some(project.clips[index].position_ns);
                            Ok(Selected::Part(index))
                        });
                        if let Some(start) = start {
                            self.studio.playhead = start;
                            return Task::batch([
                                shown,
                                self.update_studio(Message::StudioSeekReleased),
                            ]);
                        }
                        return shown;
                    }
                    Err(error) => self.notice = format!("Could not add the video: {error}"),
                }
            }
            Message::StudioExtra(path, result) => match result {
                Ok(footage) => {
                    self.studio.extras.insert(path, footage);
                }
                Err(error) => {
                    let name = file_name(&path);
                    if path.exists() {
                        self.notice = format!("Could not show {name}: {error}");
                    } else {
                        self.notice =
                            format!("{name} is missing. Select its part to say where it is now.");
                        self.studio.missing.insert(path);
                    }
                }
            },
            Message::StudioFind(old) => {
                return Task::perform(desktop::pick_file(FileKind::Video), move |result| {
                    Message::StudioFound(old, result)
                });
            }
            Message::StudioFound(old, result) => match result {
                Ok(None) => {}
                Ok(Some(path)) => {
                    return blocking(
                        move || {
                            let duration = library::duration_ns(&path)?;
                            Extra::open(path, duration)
                        },
                        move |result| Message::StudioReplace(old, result),
                    );
                }
                Err(error) => self.notice = format!("Could not open the file: {error}"),
            },
            Message::StudioReplace(old, result) => match result {
                Ok(found) => {
                    let selected = self.studio.selected;
                    return self.edit_project(|project| {
                        project.replace_extra(&old, &found)?;
                        Ok(selected)
                    });
                }
                Err(error) => self.notice = format!("Could not use that video: {error}"),
            },
            Message::StudioType(start, words) => self.studio.typed = Some((start, words)),
            Message::StudioTyped => {
                let Some((start, words)) = self.studio.typed.take() else {
                    return Task::none();
                };
                let (Selected::Part(index), Some(project)) =
                    (self.studio.selected, &self.studio.project)
                else {
                    return Task::none();
                };
                let Some(clip) = project.clips.get(index) else {
                    return Task::none();
                };
                let Some(time) = typed_time(&words) else {
                    self.notice =
                        format!("\u{201c}{words}\u{201d} is no time. Type it like 0:12.50.");
                    return Task::none();
                };
                let time = time.min(project.source(clip).1);
                let (from, to) = if start {
                    (time, clip.source_out_ns)
                } else {
                    (clip.source_in_ns, time)
                };
                if from >= to {
                    self.notice = "The start has to come before the end.".into();
                    return Task::none();
                }
                return self.update_studio(Message::StudioTrim(index, from, to));
            }
            Message::StudioReady(generation) => {
                let studio = &self.studio;
                if generation == studio.player_generation
                    && studio.player.is_none()
                    && studio.ready.is_none()
                    && studio.progress.is_none()
                    && studio.project.is_some()
                {
                    return self.prepare_playback();
                }
            }
            Message::StudioScroll(step) => {
                return iced::widget::operation::scroll_by(
                    LANES,
                    iced::widget::operation::AbsoluteOffset { x: step, y: 0.0 },
                );
            }
            Message::StudioScrolled(offset) => self.studio.scrolled = offset,
            Message::StudioMagnet(on) => {
                let selected = self.studio.selected;
                return self.edit_project(|project| {
                    project.set_magnet(on)?;
                    Ok(selected)
                });
            }
            Message::StudioSnap(on) => {
                if let Some(project) = &mut self.studio.project {
                    project.snap = on;
                }
            }
            Message::StudioSkip(forward) => {
                let Some(project) = &self.studio.project else {
                    return Task::none();
                };
                let last = self.studio.duration().saturating_sub(LAST_FRAME);
                let cuts = project.clips.iter().map(|clip| clip.position_ns);
                let now = self.studio.playhead;
                self.studio.playhead = if forward {
                    cuts.filter(|cut| *cut > now).min().unwrap_or(last)
                } else {
                    // Shortly after a cut, go back past it.
                    cuts.filter(|cut| cut + 300_000_000 < now)
                        .max()
                        .unwrap_or(0)
                };
                return self.update_studio(Message::StudioSeekReleased);
            }
            Message::StudioStep(step_ns) => {
                let last = self.studio.duration().saturating_sub(LAST_FRAME);
                self.studio.playhead = self
                    .studio
                    .playhead
                    .saturating_add_signed(step_ns)
                    .min(last);
                return self.update_studio(Message::StudioSeekReleased);
            }
            Message::StudioSeekReleased => {
                self.studio.seeking = false;
                if let Some(player) = &self.studio.player {
                    player.seek(Duration::from_nanos(self.studio.playhead));
                    return Task::none();
                }
                let Some(project) = &self.studio.project else {
                    return Task::none();
                };
                let Some((path, seek)) = project.timeline_to_source(self.studio.playhead) else {
                    self.studio.preview = None;
                    return Task::none();
                };
                let path = path.to_path_buf();
                self.studio.generation += 1;
                let generation = self.studio.generation;
                return blocking(
                    move || library::preview_at(&path, seek),
                    move |result| Message::StudioPreviewed(generation, result),
                );
            }
            Message::StudioPreviewed(generation, result)
                if generation == self.studio.generation =>
            {
                self.studio.preview = Some(result);
            }
            Message::StudioPreviewRendered(opened, generation, result) => {
                // One for the last clip says nothing about the one that is prepared now.
                if opened == self.studio.opened {
                    self.studio.preparing = false;
                }
                self.preview_renders = self.preview_renders.saturating_sub(1);
                if self.studio.quitting {
                    if let Ok(path) = result {
                        let _ = std::fs::remove_file(path);
                    }
                    return self.quit();
                }
                if generation == self.studio.player_generation {
                    self.studio.prepare_again = false;
                    match result {
                        Ok(path) if self.studio.wanted => self.play_file(path),
                        Ok(path) => self.studio.ready = Some(path),
                        // Nobody asked for it yet, so a problem can wait until then.
                        Err(_) if !self.studio.wanted => {}
                        Err(error) => {
                            self.studio.wanted = false;
                            self.notice = format!("Could not play the video: {error}");
                        }
                    }
                } else {
                    if let Ok(path) = result {
                        let _ = std::fs::remove_file(path);
                    }
                    if self.studio.prepare_again && !self.studio.preparing {
                        return self.prepare_playback();
                    }
                }
            }
            Message::StudioPlayerToggle => {
                let state = self
                    .studio
                    .player_status
                    .as_ref()
                    .map(|status| &status.state);
                match (&self.studio.player, state) {
                    (Some(player), Some(PreviewState::Playing)) => player.pause(),
                    (Some(player), state) => {
                        let last = self.studio.duration().saturating_sub(2 * LAST_FRAME);
                        if state == Some(&PreviewState::Ended) || self.studio.playhead >= last {
                            player.seek(Duration::ZERO);
                        }
                        player.play();
                    }
                    (None, _) => {
                        if let Some(path) = self.studio.ready.take() {
                            self.play_file(path);
                            return Task::none();
                        }
                        self.studio.wanted = true;
                        return self.prepare_playback();
                    }
                }
            }
            Message::StudioPlayerTick => {
                if let Some(player) = &self.studio.player {
                    let status = player.poll();
                    if !self.studio.seeking && status.state != PreviewState::Opening {
                        let position = status
                            .frame
                            .as_ref()
                            .map_or(status.position, |frame| frame.pts);
                        self.studio.playhead = position.as_nanos().min(u64::MAX as u128) as u64;
                    }
                    self.studio.player_status = Some(status);
                }
            }
            Message::StudioSplit => {
                if let Some((index, _)) = self.studio.part() {
                    let at = self.studio.playhead;
                    return self
                        .edit_project(|project| project.split(index, at).map(Selected::Part));
                }
            }
            Message::StudioDelete => {
                let mut all = std::mem::take(&mut self.studio.also);
                all.push(self.studio.selected);
                // From the back, so that the ones before keep their places.
                all.sort_by_key(|item| match item {
                    Selected::Part(index) | Selected::Overlay(index) => std::cmp::Reverse(*index),
                    _ => std::cmp::Reverse(0),
                });
                let before = self.studio.project.clone();
                let shown = self.edit_project(|project| {
                    let mut next = Selected::Part(0);
                    for item in all {
                        match item {
                            Selected::Part(index) => {
                                project.cut(index)?;
                                next = item;
                            }
                            Selected::Overlay(index) if index < project.creative.overlays.len() => {
                                project.creative.overlays.remove(index);
                            }
                            Selected::Music => project.creative.background_audio = None,
                            _ => return Err("Sound cannot be removed, but you can mute it.".into()),
                        }
                    }
                    Ok(next)
                });
                self.regret(before);
                return shown;
            }
            Message::StudioMovePart(later) => {
                if let Selected::Part(index) = self.studio.selected {
                    return self
                        .edit_project(|project| project.reorder(index, later).map(Selected::Part));
                }
            }
            Message::StudioUndo | Message::StudioRedo if self.studio.progress.is_none() => {
                if let Some(current) = &self.studio.project {
                    let history = &mut self.studio.history;
                    let project = if matches!(message, Message::StudioUndo) {
                        history.undo(current)
                    } else {
                        history.redo(current)
                    };
                    if let Some(project) = project {
                        return self.show_project(project, self.studio.selected);
                    }
                }
            }
            Message::StudioTrim(index, start, end) => {
                let Some(mut project) = self.studio.project.clone() else {
                    return Task::none();
                };
                if let Err(error) = project.trim(index, start, end) {
                    self.notice = error;
                    return Task::none();
                }
                self.studio.follow_trim(&project, index);
                let before = self.studio.project.clone();
                let shown = self.edit_project(|edited| {
                    *edited = project;
                    Ok(Selected::Part(index))
                });
                self.regret(before);
                return shown;
            }
            Message::StudioTrimHere(start) => {
                if let Some((index, source)) = self.studio.part()
                    && let Some(project) = &self.studio.project
                {
                    let clip = &project.clips[index];
                    let (start, end) = if start {
                        (source, clip.source_out_ns)
                    } else {
                        (clip.source_in_ns, source)
                    };
                    return self.update_studio(Message::StudioTrim(index, start, end));
                }
            }
            Message::StudioNudge(start, step_ns) => {
                if let Selected::Part(index) = self.studio.selected
                    && let Some(project) = &self.studio.project
                    && let Some(clip) = project.clips.get(index)
                {
                    let (mut from, mut to) = (clip.source_in_ns, clip.source_out_ns);
                    if start {
                        from = from.saturating_add_signed(step_ns);
                    } else {
                        to = to
                            .saturating_add_signed(step_ns)
                            .min(project.source(clip).1);
                    }
                    if from < to {
                        return self.update_studio(Message::StudioTrim(index, from, to));
                    }
                }
            }
            Message::StudioPlace(index, x, y, size) if self.studio.progress.is_none() => {
                // One drag is one step to undo.
                let moving = std::mem::discriminant(&Change::Text(String::new()));
                return self.change(Selected::Overlay(index), moving, |project| {
                    match project.creative.overlays.get_mut(index) {
                        Some(Overlay::Image(image)) => {
                            (image.x, image.y) = (x, y);
                            image.width = size.unwrap_or(image.width).clamp(1, 10_000);
                        }
                        Some(Overlay::Text(title)) => {
                            (title.x, title.y) = (x, y);
                            title.font_size = size.unwrap_or(title.font_size).clamp(1, 512);
                        }
                        None => {}
                    }
                });
            }
            Message::StudioPlaced => self.studio.history.settle(),
            Message::StudioFormat => self.studio.format_open = !self.studio.format_open,
            Message::StudioFraming(framing) => {
                let selected = self.studio.selected;
                return self.edit_project(|project| {
                    project.framing = framing;
                    Ok(selected)
                });
            }
            Message::StudioPan(x, y) if self.studio.progress.is_none() => {
                // One drag is one step to undo.
                let moving = std::mem::discriminant(&Change::Across(0));
                let selected = self.studio.selected;
                return self.change(selected, moving, |project| {
                    if let Some(framing) = &mut project.framing {
                        (framing.x, framing.y) = (x, y);
                    }
                });
            }
            Message::StudioExport(export) => {
                if let Some(project) = &mut self.studio.project {
                    project.export = export;
                }
            }
            Message::StudioCancel => {
                if let Some(job) = &self.export {
                    job.cancel();
                }
            }
            Message::StudioChange(change) if self.studio.progress.is_none() => {
                let selected = self.studio.selected;
                let height = self.studio.video().1;
                return self.change(selected, std::mem::discriminant(&change), |project| {
                    apply(project, selected, change, height);
                });
            }
            Message::StudioTrackMute(stream, muted) => {
                return self.edit_project(|project| {
                    for track in &mut project.audio_tracks {
                        if track.stream == stream {
                            track.muted = muted;
                        }
                    }
                    Ok(Selected::Sound(stream))
                });
            }
            Message::StudioAdd(Adding::Text) => {
                self.studio.format_open = false;
                let (width, height) = self.studio.frame().size;
                let (now, words) = (self.studio.playhead, "Your text");
                return self.edit_project(|project| {
                    let font_size = (height.min(width) * 9 / 100).clamp(12, 512) as u16;
                    let length = timeline::measure(words, f32::from(font_size)).width;
                    let left = (1.0 - length / width as f32).max(0.0) / 2.0;
                    let end = project.timeline_duration_ns();
                    let overlays = &mut project.creative.overlays;
                    overlays.push(Overlay::Text(TextOverlay {
                        text: words.into(),
                        start_ns: now.min(end.saturating_sub(1_000_000_000)),
                        end_ns: (now + 3_000_000_000).min(end),
                        x: (left * 10_000.0) as u16,
                        y: 7_600,
                        font_size,
                    }));
                    let index = overlays.len() - 1;
                    project.validate()?;
                    Ok(Selected::Overlay(index))
                });
            }
            Message::StudioAdd(adding) => {
                self.studio.format_open = false;
                let kind = match adding {
                    Adding::Video => FileKind::Video,
                    Adding::Picture => FileKind::Picture,
                    _ => FileKind::Music,
                };
                let opened = self.studio.opened;
                return Task::perform(desktop::pick_file(kind), move |result| {
                    Message::StudioPicked(opened, adding, result)
                });
            }
            Message::StudioPicked(opened, adding, result) if opened == self.studio.opened => {
                match result {
                    Ok(None) => {}
                    Ok(Some(path)) if adding == Adding::Music => {
                        let file = path.clone();
                        return blocking(
                            move || library::duration_ns(&file),
                            move |result| Message::StudioMusic(opened, Some(path), result),
                        );
                    }
                    Ok(Some(path)) => return self.add_files(vec![path], None, None),
                    Err(error) => self.notice = format!("Could not open the file: {error}"),
                }
            }
            Message::StudioMusic(opened, add, result) if opened == self.studio.opened => {
                match result {
                    Ok(length) => {
                        self.studio.music_ns = Some(length);
                        if let Some(path) = add {
                            return self.edit_project(|project| {
                                project.creative.background_audio = Some(BackgroundAudio {
                                    path,
                                    position_ns: 0,
                                    source_in_ns: 0,
                                    source_out_ns: length.min(project.timeline_duration_ns()),
                                    fade_in_ns: 0,
                                    fade_out_ns: 0,
                                });
                                Ok(Selected::Music)
                            });
                        }
                    }
                    Err(error) => self.notice = format!("Could not read the music: {error}"),
                }
            }
            Message::StudioZoom(zoom) => self.studio.zoom = zoom,
            Message::StudioSaved(result) => {
                let Some(project) = self.studio.saving.take() else {
                    return Task::none();
                };
                self.studio.save_error = result.err();
                if self.studio.save_error.is_none() {
                    self.studio.kept = Some(project);
                }
                if self.studio.quitting {
                    return self.quit();
                }
                if let Some((barrier, action)) = self.studio.after_save.take() {
                    if barrier == SaveBarrier::Finished {
                        return action(self);
                    }
                    if let Some(error) = &self.studio.save_error {
                        self.notice = format!("Could not save Studio edits: {error}");
                    } else if self.studio.project == self.studio.kept {
                        return action(self);
                    } else {
                        self.studio.after_save = Some((barrier, action));
                        return self.keep_project();
                    }
                }
            }
            Message::ClipsTrashed(result, removed_open_clip) => {
                self.studio.trashing = false;
                if removed_open_clip {
                    self.studio.close();
                }
                if self.studio.quitting {
                    return self.quit();
                }
                return self.update(Message::ActionDone(result));
            }
            Message::StudioRender if self.export.is_none() && !self.studio.finishing_save() => {
                let Some(project) = self.studio.project.clone() else {
                    return Task::none();
                };
                self.studio.exported = None;
                let progress = Arc::new(Mutex::new(0));
                self.studio.progress = Some(progress.clone());
                let cancel = Arc::new(AtomicBool::new(false));
                self.exports += 1;
                let id = self.exports;
                self.export = Some(ExportJob {
                    id,
                    media: project.media.clone(),
                    progress: progress.clone(),
                    cancel: cancel.clone(),
                });
                let export = project.export;
                return blocking(
                    move || {
                        crate::studio::render(&project, export, &cancel, &|percent| {
                            *progress.lock().unwrap() = percent
                        })
                    },
                    move |result| Message::StudioRendered(id, result),
                );
            }
            Message::StudioRendered(id, result) => {
                let Some(job) = self.export.take_if(|job| job.id == id) else {
                    return Task::none();
                };
                // The clip that is open now may be another one.
                let open = self.studio.project.as_ref();
                let own = open.is_some_and(|project| project.media == job.media);
                if own {
                    self.studio.progress = None;
                }
                let mut scan = Task::none();
                match result {
                    Ok(path) => {
                        self.notice = "Video exported to your clips.".into();
                        if own {
                            self.studio.exported = Some(path);
                        }
                        scan = self.scan();
                    }
                    Err(_) if job.cancelled() => self.notice = "Export cancelled.".into(),
                    Err(error) => {
                        let name = file_name(&job.media);
                        self.notice = format!("Could not export {name}: {error}");
                    }
                }
                if self.studio.quitting {
                    return self.quit();
                }
                return scan;
            }
            Message::StudioBack if !self.studio.loading => {
                return self.after_project_write(SaveBarrier::Written, |app| {
                    app.studio.close();
                    app.show_tab(Tab::Clips);
                    Task::none()
                });
            }
            _ => {}
        }
        Task::none()
    }

    /// Change something that a slider, a text field or a drag keeps changing.
    fn change(
        &mut self,
        selected: Selected,
        kind: std::mem::Discriminant<Change>,
        change: impl FnOnce(&mut Project),
    ) -> Task<Message> {
        let Some(previous) = self.studio.project.clone() else {
            return Task::none();
        };
        self.studio
            .history
            .remember_once(&previous, (selected, kind));
        if let Some(project) = &mut self.studio.project {
            change(project);
        }
        self.studio.cut = None;
        if self.studio.player.is_some() || self.studio.preparing || self.studio.ready.is_some() {
            // The prepared video no longer matches, so go back to the plain frame.
            self.studio.stop();
            let seek = self.update_studio(Message::StudioSeekReleased);
            return Task::batch([seek, self.prepare_early()]);
        }
        Task::none()
    }

    pub(super) fn studio_view(&self) -> Element<'_, Message> {
        let Some(project) = self.studio.shown() else {
            return column![
                style::action("Back to clips", style::secondary).on_press(Message::StudioBack),
                style::title(if self.studio.loading {
                    "Opening clip…"
                } else {
                    "This clip could not be opened"
                }),
            ]
            .spacing(style::GROUP)
            .into();
        };
        let width = self.content_width();
        let beside = width >= 780.0;
        let hint = if only_clip(project) { HINT } else { 0.0 };
        // An upright video is narrow unless it is tall, so its tracks take less and scroll.
        let (wide, high) = self.studio.frame().size;
        let upright = high > wide;
        let lanes = timeline::height(project).min(if upright { 150.0 } else { 250.0 });
        let tracks = lanes + 24.0 + hint;
        // Whatever the bars and tracks leave belongs to the picture.
        let free = self.window.height - 20.0 - 2.0 * 18.0 - 40.0 - 56.0 - tracks - 3.0 * 14.0;
        let height = if beside {
            free.max(200.0)
        } else if upright {
            // As much as leaves the play button in sight.
            let below = (width * 9.0 / 16.0).min(360.0);
            (self.window.height - 200.0).min(480.0).max(below)
        } else {
            (width * 9.0 / 16.0).min(360.0)
        };
        let stage = container(self.stage(project))
            .id(STAGE)
            .width(Length::Fill)
            .height(height)
            .clip(true)
            .style(style::stage);
        // What it shows slides in whenever something else is selected.
        let kind = match self.studio.selected() {
            _ if self.studio.format_open => 3,
            Selected::Part(_) => 0,
            Selected::Sound(_) => 1,
            Selected::Overlay(index) => 8 + index as u64,
            Selected::Music => 2,
        };
        let inspector = slide(
            self.inspector(project),
            iced::Vector::new(26.0, 0.0),
            kind,
            true,
        );
        let middle: Element<'_, Message> = if beside {
            row![
                stage,
                container(style::scroll(container(inspector).padding(20)).height(Length::Fill))
                    .width(INSPECTOR)
                    .height(height)
                    .style(style::surface)
            ]
            .spacing(14)
            .into()
        } else {
            stage.into()
        };
        let mut page = column![
            self.studio_header(project),
            middle,
            self.transport(width),
            self.tracks(project, width, lanes)
        ]
        .spacing(14);
        if !beside {
            page = page.push(
                container(self.inspector(project))
                    .padding(20)
                    .width(Length::Fill)
                    .style(style::surface),
            );
        }
        page.into()
    }

    fn studio_header(&self, project: &Project) -> Element<'_, Message> {
        let title = self
            .clips
            .iter()
            .find(|clip| clip.path == project.media)
            .map_or_else(|| super::clip_name(&project.media), clips::title);
        let idle = self.studio.progress.is_none();
        let saved = match &self.studio.save_error {
            Some(error) => style::note(format!("Not saved: {error}")).style(|theme| text::Style {
                color: Some(style::warning(theme)),
            }),
            None => style::note("Edits save themselves"),
        };
        let mut header = row![
            style::icon_button(
                style::LEFT,
                "Back to clips",
                style::body,
                Some(Message::StudioBack)
            ),
            // Only the name and the note give way when the window is narrow.
            container(
                row![
                    crate::ui::ellipsis::line(title, style::SECTION, style::STRONG),
                    saved.wrapping(text::Wrapping::None),
                ]
                .spacing(10)
                .align_y(Alignment::Center)
            )
            .width(Length::Fill)
            .clip(true),
            style::icon_button(
                style::UNDO,
                "Undo (Ctrl+Z)",
                style::body,
                (idle && !!self.studio.history.can_undo()).then_some(Message::StudioUndo),
            ),
            style::icon_button(
                style::REDO,
                "Redo (Ctrl+Shift+Z)",
                style::body,
                (idle && !!self.studio.history.can_redo()).then_some(Message::StudioRedo),
            ),
        ]
        .spacing(10)
        .height(style::CONTROL)
        .align_y(Alignment::Center);
        if let Some(path) = &self.studio.exported {
            header = header.push(
                style::action("Play export", style::secondary)
                    .on_press(Message::Open(path.clone())),
            );
        }
        header = header.push(
            style::action(
                "Format",
                if self.studio.format_open {
                    style::chosen
                } else {
                    style::secondary
                },
            )
            .on_press(Message::StudioFormat),
        );
        header
            .push(if let Some(progress) = &self.studio.progress {
                let percent = *progress.lock().unwrap();
                // The text says how far it is, so the bar goes first when space runs out.
                let bar = (self.content_width() >= 640.0)
                    .then(|| container(style::progress(0.0..=100.0, percent as f32)).width(110));
                Element::from(
                    row![
                        bar,
                        text(format!("Exporting {percent}%"))
                            .size(style::SMALL)
                            .width(104),
                        style::action("Cancel", style::secondary).on_press(Message::StudioCancel),
                    ]
                    .spacing(12)
                    .align_y(Alignment::Center),
                )
            } else {
                style::icon_action(style::EXPORT, "Export", style::primary, style::on_accent)
                    .on_press_maybe(self.export.is_none().then_some(Message::StudioRender))
                    .into()
            })
            .into()
    }

    /// The missing video under the playhead.
    fn missing_part<'a>(&self, project: &'a Project) -> Option<&'a std::path::Path> {
        let (index, _) = self.studio.part()?;
        let path = &project.clips.get(index)?.extra.as_ref()?.path;
        self.studio.missing.contains(path).then_some(path)
    }

    fn stage<'a>(&'a self, project: &'a Project) -> Element<'a, Message> {
        let studio = &self.studio;
        let frame = studio
            .player_status
            .as_ref()
            .and_then(|status| status.frame.as_ref());
        let message = |words: String| -> Element<'a, Message> {
            container(text(words).size(style::SMALL))
                .center(Length::Fill)
                .into()
        };
        let picture: Element<'_, Message> = match (frame, &studio.preview) {
            (Some(frame), _) => image(Handle::from_rgba(
                frame.width,
                frame.height,
                frame.rgba.clone(),
            ))
            .width(Length::Fill)
            .height(Length::Fill)
            .into(),
            (None, Some(Ok(preview))) => image(preview.image.clone())
                .width(Length::Fill)
                .height(Length::Fill)
                .into(),
            (None, Some(Err(error))) => message(match self.missing_part(project) {
                Some(path) => format!("{} is missing", file_name(path)),
                None => format!("No preview: {error}"),
            }),
            // Nothing is there between parts, and it stays black in the video as well.
            (None, None) if studio.part().is_none() => space().into(),
            (None, None) => message("Loading picture…".into()),
        };
        // Where the video has another shape than the decoded picture, or is to get one, it is
        // placed here. The prepared video has its shape already.
        let picture: Element<'_, Message> = match &studio.preview {
            Some(Ok(preview))
                if frame.is_none()
                    && (project.framing.is_some()
                        || !framing::is_wide(studio.video())
                        || preview.size.is_some_and(|size| !framing::is_wide(size))) =>
            {
                Backdrop {
                    layout: studio.frame(),
                    image: preview.image.clone(),
                    content: preview.size,
                }
                .view()
            }
            _ => picture,
        };
        let placement = Placement {
            project,
            playhead: studio.playhead,
            selected: studio.selected(),
            video: studio.frame().size,
            framing: project.framing.map(|framing| (studio.frame(), framing)),
            pictures: &studio.pictures,
            rendered: frame.is_some(),
            editable: studio.progress.is_none(),
            snap: project.snap && !self.modifiers.alt(),
        }
        .view();
        let mut layers = stack![picture, placement];
        let status = studio.player_status.as_ref();
        let words = match status.map(|status| &status.state) {
            Some(PreviewState::Failed(error)) => Some(format!("Playback failed: {error}")),
            _ if studio.preparing && studio.wanted => Some("Preparing playback…".into()),
            _ => status
                .and_then(|status| status.audio_warning.as_ref())
                .map(|warning| format!("No sound: {warning}")),
        };
        let words = match &studio.over {
            Some(over) if over.usable => Some("Drop it to add it here".into()),
            Some(_) => Some("Lith can use videos, pictures and music".into()),
            None => words,
        };
        if let Some((cut, _)) = studio.cut.as_ref().filter(|_| words.is_none()) {
            layers = layers.push(
                container(
                    container(
                        row![
                            text(cut.as_str()).size(style::SMALL),
                            style::action("Bring it back", style::secondary)
                                .on_press(Message::StudioUndo),
                        ]
                        .spacing(12)
                        .align_y(Alignment::Center),
                    )
                    .padding(iced::Padding::from([6, 6]).left(16))
                    .style(style::badge),
                )
                .padding(16)
                .center_x(Length::Fill)
                .align_bottom(Length::Fill),
            );
        }
        if let Some(words) = words {
            layers = layers.push(
                container(
                    container(text(words).size(style::SMALL))
                        .padding([8, 16])
                        .style(style::badge),
                )
                .padding(16)
                .center_x(Length::Fill)
                .align_bottom(Length::Fill),
            );
        }
        layers.into()
    }

    /// Cutting tools, playback and things to add, always in the same place.
    fn transport(&self, width: f32) -> Element<'_, Message> {
        let studio = &self.studio;
        let idle = studio.progress.is_none();
        let inside = studio.part().is_some_and(|(index, source)| {
            studio.project.as_ref().is_some_and(|project| {
                let clip = &project.clips[index];
                source > clip.source_in_ns && source < clip.source_out_ns
            })
        });
        let tool = |icon, label: &'static str, enabled: bool, message| {
            style::icon_button(
                icon,
                label,
                style::body,
                (enabled && idle).then_some(message),
            )
        };
        let project = studio.shown();
        let switch =
            |icon, on: bool, yes: &'static str, no: &'static str, message: fn(bool) -> Message| {
                style::icon_switch(
                    icon,
                    on,
                    if on { yes } else { no },
                    idle.then(|| message(!on)),
                )
            };
        let removable = match studio.selected() {
            Selected::Part(_) => studio
                .project
                .as_ref()
                .is_some_and(|project| project.clips.len() > 1),
            Selected::Sound(_) => false,
            _ => true,
        };
        let cuts = row![
            tool(
                style::SCISSORS,
                "Split at the playhead (S)",
                inside,
                Message::StudioSplit
            ),
            tool(
                style::START_HERE,
                "Start here (I)",
                inside,
                Message::StudioTrimHere(true)
            ),
            tool(
                style::END_HERE,
                "End here (O)",
                inside,
                Message::StudioTrimHere(false)
            ),
            tool(
                style::TRASH,
                "Remove what is selected (Delete)",
                removable,
                Message::StudioDelete
            ),
            switch(
                style::MAGNET,
                project.is_some_and(|project| project.magnet),
                "Magnet is on: parts stick together (M)",
                "Magnet is off: parts stay where you drop them (M)",
                Message::StudioMagnet,
            ),
            switch(
                style::SNAP,
                project.is_some_and(|project| project.snap),
                "Snapping is on, hold Alt to pause it (N)",
                "Snapping is off (N)",
                Message::StudioSnap,
            ),
        ]
        .spacing(2);

        let playing = studio
            .player_status
            .as_ref()
            .is_some_and(|status| status.state == PreviewState::Playing);
        let play = style::tip(
            button(
                container(style::icon(
                    if playing { style::PAUSE } else { style::PLAY },
                    24.0,
                    style::on_accent,
                ))
                .center(Length::Fill),
            )
            .padding(0)
            .width(64)
            .height(44)
            .style(style::primary)
            .on_press_maybe((!studio.wanted).then_some(Message::StudioPlayerToggle)),
            if playing {
                "Pause (Space)"
            } else {
                "Play (Space)"
            },
            Position::Top,
        );
        let duration = studio.duration() as f64 / 1e9;
        let now = (studio.playhead as f64 / 1e9).min(duration);
        let playback = row![
            text(precise(now))
                .font(style::MEDIUM)
                .width(74)
                .align_x(Alignment::End),
            tool(
                style::SKIP_BACK,
                "Previous cut",
                true,
                Message::StudioSkip(false)
            ),
            play,
            tool(
                style::SKIP_FORWARD,
                "Next cut",
                true,
                Message::StudioSkip(true)
            ),
            style::note(precise(duration)).width(74),
        ]
        .spacing(8)
        .align_y(Alignment::Center);

        let add = |icon, label: &'static str, adding| -> Element<'_, Message> {
            let message = idle.then_some(Message::StudioAdd(adding));
            if width >= 1080.0 {
                style::icon_action(icon, label, style::secondary, style::body)
                    .on_press_maybe(message)
                    .into()
            } else {
                style::icon_button(
                    icon,
                    format!("Add {}", label.to_lowercase()),
                    style::body,
                    message,
                )
            }
        };
        let has_music = studio
            .project
            .as_ref()
            .is_some_and(|project| project.creative.background_audio.is_some());
        let mut adds = row![
            add(style::CLIPS, "Video", Adding::Video),
            add(style::TEXT, "Text", Adding::Text),
            add(style::PICTURE, "Picture", Adding::Picture),
        ]
        .spacing(6);
        if !has_music {
            adds = adds.push(add(style::MUSIC, "Music", Adding::Music));
        }
        if width < 620.0 {
            return column![
                container(playback).center_x(Length::Fill),
                row![cuts, space().width(Length::Fill), adds]
            ]
            .spacing(10)
            .into();
        }
        container(
            row![
                container(cuts).width(Length::FillPortion(1)),
                playback,
                container(adds)
                    .width(Length::FillPortion(1))
                    .align_x(Alignment::End),
            ]
            .align_y(Alignment::Center),
        )
        .height(56)
        .padding([6, 10])
        .style(|theme: &iced::Theme| {
            style::filled_shape(theme.extended_palette().background.weak.color, style::PILL)
        })
        .into()
    }

    fn tracks<'a>(&'a self, project: &'a Project, width: f32, height: f32) -> Element<'a, Message> {
        let studio = &self.studio;
        let visible = width - HEADS - 24.0;
        let lanes = Timeline {
            project: studio.project.as_ref().unwrap_or(project),
            draft: studio.draft.as_deref(),
            landed: &studio.landed,
            film: &studio.film,
            waves: &studio.waves,
            selected: studio.selected,
            also: &studio.also,
            playhead: studio.playhead,
            music_ns: studio.music_ns.unwrap_or(u64::MAX),
            editable: studio.progress.is_none(),
            modifiers: self.modifiers,
            extras: &studio.extras,
            over: studio.over.as_ref().and_then(|over| over.time),
            view: (studio.scrolled, visible),
        }
        .view(visible * studio.zoom);
        let lanes = style::scroll(lanes)
            .id(LANES)
            .on_scroll(|view| Message::StudioScrolled(view.absolute_offset().x))
            .direction(Direction::Horizontal(if studio.zoom > 1.0 {
                style::scrollbar()
            } else {
                Scrollbar::hidden()
            }))
            .width(Length::Fill);
        let heads = timeline::heads(project, |kind| self.lane_head(project, kind));
        let zoom = container(
            row![
                style::icon(style::SEARCH, 15.0, style::muted),
                style::slide(1.0..=10.0, studio.zoom, Message::StudioZoom)
                    .step(0.25_f32)
                    .width(HEADS - 44.0),
            ]
            .spacing(6)
            .align_y(Alignment::Center),
        )
        .padding(iced::Padding::ZERO.left(4))
        .center_y(timeline::RULER);
        let mut lines = column![
            style::scroll(
                row![
                    container(stack![
                        heads,
                        style::tip(zoom, "Zoom the timeline", Position::Top)
                    ])
                    .width(HEADS),
                    lanes
                ]
                .height(timeline::height(project)),
            )
            .height(height)
        ];
        if only_clip(project) {
            let words = "Drop videos, pictures or music here to add them";
            lines = lines.push(
                container(style::note(words))
                    .center_x(Length::Fill)
                    .center_y(HINT),
            );
        }
        container(lines).padding([12, 12]).style(style::well).into()
    }

    /// A track's name on the left; pressing it selects the track.
    fn lane_head<'a>(&'a self, project: &'a Project, kind: LaneKind) -> Element<'a, Message> {
        let (icon, name, target) = match kind {
            LaneKind::Film => (style::CLIPS, "Video".to_owned(), None),
            LaneKind::Music => (style::MUSIC, "Music".into(), Some(Selected::Music)),
            LaneKind::Overlay(index) => {
                let picture = matches!(project.creative.overlays[index], Overlay::Image(_));
                let (icon, name) = if picture {
                    (style::PICTURE, "Picture")
                } else {
                    (style::TEXT, "Text")
                };
                (icon, name.into(), Some(Selected::Overlay(index)))
            }
            LaneKind::Sound(stream) => {
                let track = project
                    .audio_tracks
                    .iter()
                    .find(|track| track.stream == stream);
                let muted = track.is_some_and(|track| track.muted);
                let name = track.map_or_else(String::new, |track| track.title.clone());
                let mute = button(style::icon(
                    if muted {
                        style::SPEAKER_OFF
                    } else {
                        style::SPEAKER
                    },
                    style::ICON,
                    if muted { style::live } else { style::muted },
                ))
                .padding(4)
                .style(style::quiet)
                .on_press_maybe(
                    self.studio
                        .progress
                        .is_none()
                        .then_some(Message::StudioTrackMute(stream, !muted)),
                );
                return row![
                    style::tip(mute, if muted { "Unmute" } else { "Mute" }, Position::Right),
                    button(
                        text(name)
                            .size(style::TINY)
                            .font(style::MEDIUM)
                            .wrapping(text::Wrapping::None)
                    )
                    .padding([4, 2])
                    .style(style::plain)
                    .on_press(Message::StudioSelect(Selected::Sound(stream))),
                ]
                .spacing(2)
                .align_y(Alignment::Center)
                .into();
            }
        };
        let content = row![
            style::icon(icon, style::ICON, style::muted),
            text(name).size(style::TINY).font(style::MEDIUM)
        ]
        .spacing(6)
        .align_y(Alignment::Center);
        button(content)
            .padding([4, 4])
            .style(style::plain)
            .on_press_maybe(target.map(Message::StudioSelect))
            .into()
    }

    /// Controls for the selected thing only.
    fn inspector<'a>(&'a self, project: &'a Project) -> Element<'a, Message> {
        let idle = self.studio.progress.is_none();
        let heading = |words: String, detail: String| {
            column![style::section(words), style::note(detail)].spacing(4)
        };
        let slider = |label: &'static str,
                      shown: String,
                      range: std::ops::RangeInclusive<f32>,
                      value: f32,
                      change: fn(f32) -> Change|
         -> Element<'a, Message> {
            let control: Element<'a, Message> = if idle {
                style::slide(range, value, move |value: f32| {
                    Message::StudioChange(change(value))
                })
                .step(0.5_f32)
                .into()
            } else {
                style::progress(range, value)
            };
            column![
                row![
                    text(label).size(style::SMALL).width(Length::Fill),
                    text(shown).size(style::SMALL).font(style::MEDIUM)
                ],
                control
            ]
            .spacing(4)
            .into()
        };
        let remove = |label| {
            style::wide_action(label, style::danger)
                .on_press_maybe(idle.then_some(Message::StudioDelete))
        };
        let seconds = |ns: u64| ns as f64 / 1e9;
        if self.studio.format_open {
            let export = project.export;
            let framing = project.framing;
            let (width, height) = framing::layout(self.studio.video(), framing, export.size).size;
            let mut panel = column![
                heading("Format".into(), "For the whole video.".into()),
                style::segments(
                    [
                        ("Original", None),
                        ("9:16", Some(Aspect::Tall)),
                        ("1:1", Some(Aspect::Square)),
                        ("16:9", Some(Aspect::Wide)),
                    ],
                    &framing.map(|framing| framing.aspect),
                    move |aspect: Option<Aspect>| {
                        Message::StudioFraming(aspect.map(|aspect| Framing {
                            aspect,
                            ..framing.unwrap_or_else(|| Framing::new(aspect))
                        }))
                    },
                ),
            ]
            .spacing(18);
            if let Some(framing) = framing {
                panel = panel.push(style::segments(
                    [("Fill", false), ("Fit", true)],
                    &framing.fit,
                    move |fit| Message::StudioFraming(Some(Framing { fit, ..framing })),
                ));
                if framing.fit {
                    panel = panel.push(style::segments(
                        [("Black", false), ("Blurred", true)],
                        &framing.blur,
                        move |blur| Message::StudioFraming(Some(Framing { blur, ..framing })),
                    ));
                } else {
                    let layout = self.studio.frame();
                    panel = panel.push(slider(
                        "Zoom",
                        format!("{:.1}\u{d7}", f32::from(framing.zoom) / 100.0),
                        100.0..=f32::from(framing::MAX_ZOOM),
                        f32::from(framing.zoom),
                        |value| Change::Zoom(value as u16),
                    ));
                    if layout.from.width < layout.source.0 {
                        panel = panel.push(slider(
                            "Left to right",
                            format!("{}%", framing.x / 100),
                            0.0..=100.0,
                            f32::from(framing.x) / 100.0,
                            |value| Change::Across((value * 100.0) as u16),
                        ));
                    }
                    if layout.from.height < layout.source.1 {
                        panel = panel.push(slider(
                            "Top to bottom",
                            format!("{}%", framing.y / 100),
                            0.0..=100.0,
                            f32::from(framing.y) / 100.0,
                            |value| Change::Down((value * 100.0) as u16),
                        ));
                    }
                    panel = panel.push(style::note("You can also drag the picture."));
                }
            }
            let label = |words| text(words).size(style::SMALL);
            return panel
                .push(style::line())
                .push(
                    column![
                        label("Export size"),
                        style::segments(
                            [
                                ("Original", None),
                                ("1080p", Some(1080)),
                                ("720p", Some(720)),
                            ],
                            &export.size,
                            move |size| Message::StudioExport(Export { size, ..export }),
                        ),
                        style::note(format!("{width} \u{d7} {height} pixels")),
                    ]
                    .spacing(6),
                )
                .push(
                    column![
                        label("Quality"),
                        style::segments(
                            [
                                ("Small", Quality::Small),
                                ("Good", Quality::Good),
                                ("Best", Quality::Best),
                            ],
                            &export.quality,
                            move |quality| Message::StudioExport(Export { quality, ..export }),
                        ),
                        style::note("Better quality makes a larger file."),
                    ]
                    .spacing(6),
                )
                .into();
        }
        if !self.studio.also.is_empty() {
            return column![
                heading(
                    format!("{} selected", self.studio.also.len() + 1),
                    "Drag one of them to move all of them.".into(),
                ),
                remove("Remove them"),
            ]
            .spacing(18)
            .into();
        }
        match self.studio.selected() {
            Selected::Part(index) => {
                let Some(clip) = project.clips.get(index) else {
                    return space().into();
                };
                let count = project.clips.len();
                let length = precise(seconds(clip.source_out_ns - clip.source_in_ns));
                let mut panel = column![
                    heading(
                        if count == 1 {
                            "Video".into()
                        } else {
                            format!("Part {} of {count}", index + 1)
                        },
                        format!("{length} long. Drag the ends of the video, or type a time and press Enter."),
                    ),
                    self.stepper("Starts at", seconds(clip.source_in_ns), true),
                    self.stepper("Ends at", seconds(clip.source_out_ns), false),
                ]
                .spacing(18);
                let lost = clip.extra.as_ref().map(|extra| &extra.path);
                if let Some(path) = lost.filter(|path| self.studio.missing.contains(*path)) {
                    panel = panel
                        .push(style::note(format!(
                            "{} was moved, renamed or deleted.",
                            file_name(path)
                        )))
                        .push(
                            style::wide_action("Find it…", style::primary)
                                .on_press_maybe(idle.then(|| Message::StudioFind(path.clone()))),
                        );
                }
                if count > 1 {
                    let order = |icon, label: &'static str, later: bool, able: bool| {
                        style::tip(
                            style::wide_icon_action(icon, style::secondary, style::body)
                                .on_press_maybe(
                                    (idle && able).then_some(Message::StudioMovePart(later)),
                                ),
                            label,
                            Position::Top,
                        )
                    };
                    panel = panel
                        .push(
                            row![
                                order(style::LEFT, "Move earlier", false, index > 0),
                                order(style::RIGHT, "Move later", true, index + 1 < count),
                            ]
                            .spacing(style::NEAR),
                        )
                        .push(remove("Remove this part"));
                }
                panel.into()
            }
            Selected::Sound(stream) => {
                let Some(track) = project
                    .audio_tracks
                    .iter()
                    .find(|track| track.stream == stream)
                else {
                    return space().into();
                };
                let mut panel = column![
                    heading(
                        track.title.clone(),
                        "Applies to the whole video.".to_owned()
                    ),
                    slider(
                        "Volume",
                        format!("{}%", track.volume),
                        0.0..=200.0,
                        f32::from(track.volume),
                        |value| Change::Volume(value as u8),
                    ),
                    style::wide_action(
                        if track.muted { "Unmute" } else { "Mute" },
                        style::secondary
                    )
                    .on_press_maybe(idle.then_some(Message::StudioTrackMute(stream, !track.muted))),
                ]
                .spacing(18);
                if let Some(error) = &self.studio.media_error {
                    panel = panel.push(style::note(error.as_str()));
                }
                panel.into()
            }
            Selected::Overlay(index) => match project.creative.overlays.get(index) {
                Some(Overlay::Text(title)) => {
                    let height = self.studio.video().1.max(1) as f32;
                    let size = f32::from(title.font_size) / height * 100.0;
                    column![
                        heading(
                            "Text".into(),
                            "Drag it on the video to place it, and its corners to resize it."
                                .to_owned()
                        ),
                        style::input("Your text", &title.text).on_input_maybe(
                            idle.then_some(|text| Message::StudioChange(Change::Text(text)))
                        ),
                        slider("Size", format!("{size:.0}%"), 2.0..=30.0, size, |value| {
                            Change::TextSize((value * 10.0) as u16)
                        }),
                        remove("Remove text"),
                    ]
                    .spacing(18)
                    .into()
                }
                Some(Overlay::Image(picture)) => column![
                    heading(
                        "Picture".into(),
                        "Drag it on the video to place it, and its corners to resize it."
                            .to_owned()
                    ),
                    slider(
                        "Size",
                        format!("{}%", picture.width / 100),
                        2.0..=100.0,
                        f32::from(picture.width) / 100.0,
                        |value| Change::Width((value * 100.0) as u16),
                    ),
                    slider(
                        "Opacity",
                        format!("{}%", picture.opacity),
                        5.0..=100.0,
                        f32::from(picture.opacity),
                        |value| Change::Opacity(value as u8),
                    ),
                    remove("Remove picture"),
                ]
                .spacing(18)
                .into(),
                None => space().into(),
            },
            Selected::Music => {
                let Some(audio) = &project.creative.background_audio else {
                    return space().into();
                };
                let longest = (seconds(audio.source_out_ns - audio.source_in_ns) / 2.0).min(10.0);
                let fade = |label, value: u64, change| {
                    let value = seconds(value) as f32;
                    let range = 0.0..=(longest as f32).max(0.5);
                    slider(label, format!("{value:.1} s"), range, value, change)
                };
                column![
                    heading(
                        "Music".into(),
                        "Drag its ends on the timeline to choose when it plays.".to_owned()
                    ),
                    fade("Fade in", audio.fade_in_ns, |value| {
                        Change::FadeIn((f64::from(value) * 1e9) as u64)
                    }),
                    fade("Fade out", audio.fade_out_ns, |value| {
                        Change::FadeOut((f64::from(value) * 1e9) as u64)
                    }),
                    remove("Remove music"),
                ]
                .spacing(18)
                .into()
            }
        }
    }
}

impl App {
    /// A time in the source that can be typed, with buttons that move it by a tenth of a second.
    fn stepper(&self, label: &'static str, value: f64, start: bool) -> Element<'_, Message> {
        let idle = self.studio.progress.is_none();
        let step = |icon, hint: &'static str, step_ns| {
            style::icon_button(
                icon,
                hint,
                style::body,
                idle.then_some(Message::StudioNudge(start, step_ns)),
            )
        };
        let shown = match &self.studio.typed {
            Some((typed, words)) if *typed == start => words.clone(),
            _ => precise(value),
        };
        let time = style::input("0:00.00", &shown)
            .padding([8, 4])
            .width(74)
            .align_x(Alignment::Center)
            .on_input_maybe(idle.then_some(move |words| Message::StudioType(start, words)))
            .on_submit(Message::StudioTyped);
        row![
            text(label).size(style::SMALL).width(Length::Fill),
            container(
                row![
                    step(style::MINUS, "A tenth of a second earlier", -100_000_000),
                    time,
                    step(style::PLUS, "A tenth of a second later", 100_000_000),
                ]
                .align_y(Alignment::Center)
            )
            .style(|theme: &iced::Theme| {
                style::filled_shape(
                    theme.extended_palette().background.neutral.color,
                    style::PILL,
                )
            }),
        ]
        .align_y(Alignment::Center)
        .into()
    }
}

fn apply(project: &mut Project, selected: Selected, change: Change, video_height: u32) {
    if let Some(framing) = &mut project.framing {
        match change {
            Change::Zoom(zoom) => framing.zoom = zoom.clamp(100, framing::MAX_ZOOM),
            Change::Across(x) => framing.x = x.min(10_000),
            Change::Down(y) => framing.y = y.min(10_000),
            _ => {}
        }
    }
    let creative = &mut project.creative;
    match selected {
        Selected::Sound(stream) => {
            if let Change::Volume(volume) = change
                && let Some(track) = project
                    .audio_tracks
                    .iter_mut()
                    .find(|track| track.stream == stream)
            {
                track.volume = volume;
            }
        }
        Selected::Overlay(index) => match (creative.overlays.get_mut(index), change) {
            (Some(Overlay::Text(title)), Change::Text(text)) => title.text = text,
            (Some(Overlay::Text(title)), Change::TextSize(size)) => {
                let pixels = u32::from(size) * video_height / 1000;
                title.font_size = pixels.clamp(1, 512) as u16;
            }
            (Some(Overlay::Image(image)), Change::Width(width)) => {
                image.width = width.clamp(1, 10_000);
            }
            (Some(Overlay::Image(image)), Change::Opacity(opacity)) => {
                image.opacity = opacity.min(100);
            }
            _ => {}
        },
        Selected::Music => {
            if let Some(audio) = &mut creative.background_audio {
                let length = audio.source_out_ns - audio.source_in_ns;
                match change {
                    Change::FadeIn(fade) => audio.fade_in_ns = fade.min(length / 2),
                    Change::FadeOut(fade) => audio.fade_out_ns = fade.min(length / 2),
                    _ => {}
                }
            }
        }
        Selected::Part(_) => {}
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn an_upright_video_gets_a_taller_preview() {
        use crate::ui::harness::Screen;
        let (sender, _) = tokio::sync::mpsc::unbounded_channel();
        let mut app = App::new(sender, Arc::default(), super::super::Preferences::default());
        app.tab = Tab::Studio;
        let mut project = Project::of_track("clip.mp4".into(), 1_000_000_000, 0);
        // Two sound tracks, as with a microphone: the timeline is then at its tallest.
        let mut second = project.audio_tracks[0].clone();
        second.stream = 1;
        project.audio_tracks.push(second);
        let stage = |app: &App| {
            let view = app.view(iced::window::Id::unique());
            let mut screen = Screen::new(view, app.window.width, app.window.height);
            let places = screen.operate::<Places>(Box::new(Places::default()));
            places.and_then(|places| places.stage).expect("the preview")
        };
        app.studio.project = Some(project.clone());
        let wide = stage(&app).height;
        project.framing = Some(Framing::new(Aspect::Tall));
        app.studio.project = Some(project);
        assert!(stage(&app).height > wide + 50.0, "{wide}");
        // In the smallest window it still ends above the lower edge, with the controls under it.
        app.window = iced::Size::new(640.0, 480.0);
        let preview = stage(&app);
        assert!(preview.y + preview.height + 60.0 < 480.0, "{preview:?}");
    }

    #[test]
    fn a_long_name_leaves_the_header_buttons_whole() {
        use crate::ui::harness::Screen;
        let (sender, _) = tokio::sync::mpsc::unbounded_channel();
        let mut app = App::new(sender, Arc::default(), super::super::Preferences::default());
        let media = PathBuf::from(format!("/clips/{}.mp4", "a very long name ".repeat(4)));
        app.clips = vec![library::Clip::at(media.to_str().unwrap())];
        app.tab = Tab::Studio;
        app.studio.project = Some(Project::of_track(media.clone(), 1_000_000_000, 0));
        // How wide each button's words are, and whether they end inside the window.
        let measure = |app: &App, words: &[&str]| {
            let view = app.view(iced::window::Id::unique());
            let mut screen = Screen::new(view, app.window.width, app.window.height);
            let seen = screen.seen();
            words
                .iter()
                .map(|words| {
                    let bounds = seen.text(words);
                    assert!(
                        bounds.x + bounds.width <= app.window.width,
                        "{words} is cut"
                    );
                    bounds.width
                })
                .collect::<Vec<_>>()
        };
        for state in ["idle", "exported", "exporting"] {
            app.studio.exported = (state == "exported").then(|| media.clone());
            app.studio.progress = (state == "exporting").then(Default::default);
            let words: &[&str] = match state {
                "idle" => &["Format", "Export"],
                "exported" => &["Play export", "Format", "Export"],
                _ => &["Format", "Exporting 0%", "Cancel"],
            };
            app.window = iced::Size::new(3000.0, 760.0);
            let whole = measure(&app, words);
            for width in [640.0, 700.0, 1200.0] {
                app.window.width = width;
                assert_eq!(measure(&app, words), whole, "{state} at {width}");
            }
        }
    }

    #[test]
    fn clip_operations_wait_for_autosave_and_handle_failed_writes() {
        let (sender, _) = tokio::sync::mpsc::unbounded_channel();
        let mut app = App::new(sender, Arc::default(), super::super::Preferences::default());
        app.loading = false;
        let dir = std::env::temp_dir().join(format!("lith-studio-save-{}", std::process::id()));
        std::fs::create_dir(&dir).unwrap();
        let other = dir.join("other.mp4");
        let media = dir.join("clip.mp4");
        for clip in [&other, &media] {
            std::fs::write(clip, b"clip").unwrap();
        }
        app.clips = library::scan(&dir).unwrap();

        let mut original = Project::of_track(media.clone(), 1_000_000_000, 0);
        original.clips.push(TimelineClip {
            position_ns: 0,
            source_in_ns: 0,
            source_out_ns: original.duration_ns,
            extra: None,
        });
        let mut edited = original.clone();
        edited.master_volume = 110;
        for path in [media.clone(), other.clone()] {
            app.acting = false;
            app.studio.kept = Some(original.clone());
            app.studio.project = Some(edited.clone());
            let _ = app.keep_project();

            app.selected = Some(path.clone());
            app.confirm_delete = true;
            let _ = app.update(Message::Delete);
            assert!(!app.acting);
            let _ = app.update(Message::StudioSaved(Err("disk full".into())));
            assert!(app.acting);
            assert_eq!(app.studio.trashing, path == media);
            if path == media {
                let _ = app.keep_project();
                assert!(app.studio.saving.is_none());
                let _ = app.update(Message::ClipsTrashed(
                    Err("trash unavailable".into()),
                    false,
                ));
            } else {
                let _ = app.update(Message::ClipsTrashed(Ok(()), false));
            }
            assert_eq!(app.studio.kept.as_ref(), Some(&original));
            assert_eq!(app.studio.unsaved().as_ref(), Some(&edited));
            app.loading = false;
        }

        let _ = app.keep_project();
        app.studio.project = Some(original.clone());
        let _ = app.update(Message::EditClip(original.media.clone()));
        assert!(!app.studio.loading);
        assert_eq!(app.studio.saving.as_ref(), Some(&edited));

        let _ = app.update(Message::StudioSaved(Ok(())));
        assert!(!app.studio.loading);
        assert_eq!(app.studio.kept.as_ref(), Some(&edited));
        assert_eq!(app.studio.saving.as_ref(), Some(&original));

        let _ = app.update(Message::StudioSaved(Ok(())));
        assert!(app.studio.loading);
        assert!(app.studio.saving.is_none());
        std::fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn a_strip_picture_stands_in_only_where_it_shows_the_whole_video() {
        let mut project = Project::of_track("clip.mp4".into(), 1_000_000_000, 0);
        let clip = TimelineClip {
            position_ns: 0,
            source_in_ns: 0,
            source_out_ns: 1_000_000_000,
            extra: None,
        };
        let added = TimelineClip {
            extra: Some(Extra {
                path: "other.mp4".into(),
                duration_ns: 1_000_000_000,
                sound: None,
            }),
            ..clip.clone()
        };
        let picture = || vec![Handle::from_rgba(1, 1, vec![0; 4])];
        let mut studio = Studio {
            project: Some(project.clone()),
            film: picture(),
            size: Some((1920, 1080)),
            ..Studio::default()
        };
        studio
            .extras
            .insert("other.mp4".into(), (picture(), Vec::new()));
        assert!(studio.rough(&clip, 0).is_some() && studio.rough(&added, 0).is_some());
        project.framing = Some(Framing::new(Aspect::Tall));
        studio.project = Some(project);
        assert!(studio.rough(&clip, 0).is_some());
        // Nobody knows the added video's shape before its frame is decoded.
        assert!(studio.rough(&added, 0).is_none());
        studio.size = Some((1440, 1080));
        assert!(studio.rough(&clip, 0).is_none());
    }

    #[test]
    fn times_are_read_as_people_type_them() {
        let seconds = |words| typed_time(words).map(|ns| ns as f64 / 1e9);
        assert_eq!(seconds("12.5"), Some(12.5));
        assert_eq!(seconds(" 0:07,25 "), Some(7.25));
        assert_eq!(seconds("1:02:03"), Some(3723.0));
        for wrong in [
            "",
            "abc",
            "-3",
            "1:2:3:4",
            "1:",
            "1e9",
            "inf",
            "99999999999",
        ] {
            assert_eq!(typed_time(wrong), None, "{wrong}");
        }
    }

    #[test]
    fn a_missing_video_does_not_close_the_project() {
        let dir = std::env::temp_dir().join(format!("lith-missing-{}", std::process::id()));
        std::fs::create_dir(&dir).unwrap();
        let (clip, other) = (dir.join("clip.mp4"), dir.join("other.mp4"));
        for path in [&clip, &other] {
            let mut command = tokio::process::Command::new("ffmpeg");
            command
                .args("-v error -f lavfi -i testsrc=s=64x36:r=30:d=1 -c:v libx264".split(' '))
                .arg(path);
            let limit = Duration::from_secs(20);
            let output = crate::platform::media_output(&mut command, limit).unwrap();
            assert!(output.status.success(), "{output:?}");
        }
        let (mut project, ..) = open_clip(clip.clone()).unwrap();
        let extra = Extra::open(other.clone(), library::duration_ns(&other).unwrap()).unwrap();
        // First, so that the very first picture is the missing one.
        crate::studio::edit::insert(&mut project, Some(extra), 0).unwrap();
        project.save().unwrap();
        std::fs::remove_file(&other).unwrap();
        let (opened, preview, size, note) = open_clip(clip).unwrap();
        assert_eq!(opened.clips.len(), 2);
        assert!(preview.unwrap().is_err());
        assert_eq!((size, note), (Some((64, 36)), None));
        std::fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn a_real_clip_shows_its_film_and_the_sound_of_each_track() {
        let dir = std::env::temp_dir().join(format!(
            "lith-studio-media-{}-{:?}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
        std::fs::create_dir(&dir).unwrap();
        let path = dir.join("clip.mp4");
        let mut command = tokio::process::Command::new("ffmpeg");
        command
            .args("-v error -f lavfi -i testsrc=s=320x180:r=30:d=4".split(' '))
            .args("-f lavfi -i sine=d=4 -f lavfi -i anullsrc=d=4".split(' '))
            .args("-map 0:v -map 1:a -map 2:a -c:v libx264 -g 30 -c:a aac -shortest".split(' '))
            .arg(&path);
        let output = crate::platform::media_output(&mut command, Duration::from_secs(20)).unwrap();
        assert!(output.status.success(), "{output:?}");
        let length = library::duration_ns(&path).unwrap();
        let project = Project::open_or_create(path, length).unwrap().0;
        let (film, waves, error) = load_media(&project).unwrap();
        assert_eq!(error, None);
        assert!(film.len() > 4, "{} frames", film.len());
        assert_eq!(waves.len(), 2);
        let loudest = |peaks: &[f32]| {
            peaks
                .iter()
                .fold(0.0_f32, |loudest, peak| loudest.max(*peak))
        };
        assert!(loudest(&waves[0].1) > loudest(&waves[1].1));
        std::fs::remove_dir_all(dir).unwrap();
    }
}
