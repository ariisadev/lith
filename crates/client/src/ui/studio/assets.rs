//! Transient state for external pictures and music. Missing files never change the saved edit.
use super::{App, FileKind, Handle, Message, Task, blocking, desktop, file_name, library};
use crate::studio::creative::{Creative, Source};
use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(in crate::ui) struct Ticket(u64, u64);

#[derive(Debug, Clone)]
pub(in crate::ui) enum Data {
    Picture(Handle, u32, u32),
    Music(u64),
}

#[derive(Debug, Clone)]
pub(in crate::ui) enum Failure {
    Missing,
    Unreadable(String),
}

#[derive(Debug, Clone)]
pub(in crate::ui) enum Event {
    Loaded(Ticket, Source, Result<Data, Failure>),
    Find(Source),
    Picked(Ticket, Result<Option<PathBuf>, String>),
    Checked(Ticket, PathBuf, u64, Result<Data, Failure>),
}

#[derive(Debug)]
enum Status {
    Loading(Ticket),
    Ready,
    Failed(Failure),
}

#[derive(Default)]
pub(super) struct Assets {
    states: HashMap<Source, Status>,
    next: u64,
    finding: Option<(Ticket, Source)>,
}

impl Assets {
    fn ticket(&mut self, opened: u64) -> Ticket {
        self.next += 1;
        Ticket(opened, self.next)
    }

    pub(super) fn failure(&self, source: &Source) -> Option<&Failure> {
        match self.states.get(source) {
            Some(Status::Failed(failure)) => Some(failure),
            _ => None,
        }
    }

    fn target(&self, ticket: Ticket) -> Option<Source> {
        let (current, source) = self.finding.as_ref()?;
        (*current == ticket && self.failure(source).is_some()).then(|| source.clone())
    }
}

impl Failure {
    pub(super) fn message(&self, path: &Path) -> String {
        match self {
            Self::Missing => format!("{} was moved, renamed or deleted.", path.display()),
            Self::Unreadable(error) => format!("Cannot read {}: {error}", path.display()),
        }
    }
}

fn kind(source: &Source) -> FileKind {
    match source {
        Source::Picture(_) => FileKind::Picture,
        Source::Music(_) => FileKind::Music,
    }
}

fn trim_end(creative: &Creative, source: &Source) -> u64 {
    match source {
        Source::Music(path) => creative
            .background_audio
            .as_ref()
            .filter(|audio| audio.path == *path)
            .map_or(0, |audio| audio.source_out_ns),
        Source::Picture(_) => 0,
    }
}

fn inspect(source: &Source, path: &Path, end: u64, replacement: bool) -> Result<Data, Failure> {
    let checked = Source::checked_file(path).map_err(|why| {
        if matches!(path.try_exists(), Ok(false)) {
            Failure::Missing
        } else {
            Failure::Unreadable(why)
        }
    })?;
    if replacement && FileKind::of(path) != Some(kind(source)) {
        return Err(Failure::Unreadable(
            "Choose a supported file of the same kind.".into(),
        ));
    }
    match source {
        Source::Picture(_) => {
            library::picture(&checked).map(|(image, w, h)| Data::Picture(image, w, h))
        }
        Source::Music(_) => library::music_ns(&checked, end).map(Data::Music),
    }
    .map_err(Failure::Unreadable)
}

fn read(
    work: impl FnOnce() -> Result<Data, Failure> + Send + 'static,
    done: impl FnOnce(Result<Data, Failure>) -> Message + Send + 'static,
) -> Task<Message> {
    blocking(
        move || Ok(work()),
        move |result| done(result.unwrap_or_else(|e| Err(Failure::Unreadable(e)))),
    )
}

impl super::Studio {
    fn remember_asset(&mut self, path: PathBuf, data: Data) {
        let source = match data {
            Data::Picture(handle, w, h) => {
                self.pictures.insert(path.clone(), (handle, w, h));
                Source::Picture(path)
            }
            Data::Music(ns) => {
                self.music_ns = Some(ns);
                Source::Music(path)
            }
        };
        self.assets.states.insert(source, Status::Ready);
    }
}

impl App {
    /// Called after open and every edit, including undo/redo. Retain only referenced media.
    pub(super) fn sync_assets(&mut self) -> Task<Message> {
        let studio = &mut self.studio;
        let Some(project) = &studio.project else {
            return Task::none();
        };
        let sources: HashSet<_> = project.creative.sources().collect();
        let assets = &mut studio.assets;
        if assets
            .finding
            .as_ref()
            .is_some_and(|(_, source)| !sources.contains(source))
        {
            assets.finding = None;
        }
        studio
            .pictures
            .retain(|path, _| sources.contains(&Source::Picture(path.clone())));
        assets.states.retain(|source, _| sources.contains(source));
        if !sources.iter().any(|source| {
            matches!(source, Source::Music(_))
                && matches!(assets.states.get(source), Some(Status::Ready))
        }) {
            studio.music_ns = None;
        }
        let mut tasks = Vec::new();
        for source in sources {
            if assets.states.contains_key(&source) {
                continue;
            }
            let ticket = assets.ticket(studio.opened);
            let end = trim_end(&project.creative, &source);
            assets
                .states
                .insert(source.clone(), Status::Loading(ticket));
            let reading = source.clone();
            tasks.push(read(
                move || inspect(&reading, reading.path(), end, false),
                move |result| Message::StudioAsset(Event::Loaded(ticket, source, result)),
            ));
        }
        Task::batch(tasks)
    }

    pub(super) fn asset_event(&mut self, event: Event) -> Task<Message> {
        match event {
            Event::Loaded(ticket, source, result) => {
                let studio = &mut self.studio;
                if !matches!(studio.assets.states.get(&source), Some(Status::Loading(current)) if *current == ticket)
                {
                    return Task::none();
                }
                match result {
                    Ok(data) => studio.remember_asset(source.path().to_owned(), data),
                    Err(error) => {
                        self.notice = format!(
                            "{} is unavailable. Select its track and choose Find it…",
                            file_name(source.path())
                        );
                        studio.assets.states.insert(source, Status::Failed(error));
                    }
                }
            }
            Event::Find(source) => {
                if self.studio.progress.is_some() || self.studio.assets.failure(&source).is_none() {
                    return Task::none();
                }
                let ticket = self.studio.assets.ticket(self.studio.opened);
                let kind = kind(&source);
                self.studio.assets.finding = Some((ticket, source));
                return Task::perform(desktop::pick_file(kind), move |result| {
                    Message::StudioAsset(Event::Picked(ticket, result))
                });
            }
            Event::Picked(ticket, result) => {
                let Some(source) = self.studio.assets.target(ticket) else {
                    return Task::none();
                };
                match result {
                    Ok(Some(path)) => {
                        let Some(project) = &self.studio.project else {
                            return Task::none();
                        };
                        let end = trim_end(&project.creative, &source);
                        let file = path.clone();
                        return read(
                            move || inspect(&source, &file, end, true),
                            move |result| {
                                Message::StudioAsset(Event::Checked(ticket, path, end, result))
                            },
                        );
                    }
                    Ok(None) => {}
                    Err(error) => self.notice = format!("Could not open the file picker: {error}"),
                }
                self.studio.assets.finding = None;
            }
            Event::Checked(ticket, path, checked_end, result) => {
                let Some(source) = self.studio.assets.target(ticket) else {
                    return Task::none();
                };
                self.studio.assets.finding = None;
                if self.studio.progress.is_some()
                    || self.studio.finishing_save()
                    || self.studio.trashing
                {
                    return Task::none();
                }
                let data = match result {
                    Ok(data) => data,
                    Err(error) => {
                        self.notice = error.message(&path);
                        return Task::none();
                    }
                };
                let Some(project) = &self.studio.project else {
                    return Task::none();
                };
                if trim_end(&project.creative, &source) > checked_end {
                    self.notice = "The trim changed. Select the replacement again.".into();
                    return Task::none();
                }
                let duration = match &data {
                    Data::Music(ns) => Some(*ns),
                    Data::Picture(..) => None,
                };
                let selected = self.studio.selected;
                let mut creative = project.creative.clone();
                if let Err(error) = creative.relink(&source, path.clone(), duration) {
                    self.notice = error;
                    return Task::none();
                }
                let unchanged = creative == project.creative;
                self.studio.remember_asset(path, data);
                if unchanged {
                    // Restored at the original path: refresh playback without recording an edit.
                    self.studio.stop();
                    return Task::batch([
                        self.prepare_early(),
                        self.update_studio(Message::StudioSeekReleased),
                    ]);
                }
                return self.edit_project(move |project| {
                    project.creative = creative;
                    Ok(selected)
                });
            }
        }
        Task::none()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::studio::{Project, TimelineClip, creative::BackgroundAudio};
    use crate::ui::{Preferences, Tab};
    use std::{fs, sync::Arc, time::Duration};

    const SECOND: u64 = 1_000_000_000;

    fn start(app: &mut App, source: &Source) -> Ticket {
        let _ = app.update(Message::StudioAsset(Event::Find(source.clone())));
        app.studio.assets.finding.as_ref().unwrap().0
    }

    fn finish(app: &mut App, ticket: Ticket, path: &Path, end: u64, result: Result<Data, Failure>) {
        let _ = app.update(Message::StudioAsset(Event::Checked(
            ticket,
            path.to_owned(),
            end,
            result,
        )));
    }

    #[test]
    fn cancelled_invalid_and_stale_recovery_never_enter_undo_or_autosave() {
        let (sender, _) = tokio::sync::mpsc::unbounded_channel();
        let mut app = App::new(sender, Arc::default(), Preferences::default());
        app.tab = Tab::Studio;
        app.loading = false;
        let old = Source::Music("missing.wav".into());
        let new = Path::new("renamed.wav");
        let mut project = Project::of_track("clip.mp4".into(), 5 * SECOND, 0);
        project.clips.push(TimelineClip {
            position_ns: 0,
            source_in_ns: 0,
            source_out_ns: 5 * SECOND,
            extra: None,
        });
        project.creative.background_audio = Some(BackgroundAudio {
            path: old.path().into(),
            position_ns: SECOND,
            source_in_ns: SECOND / 2,
            source_out_ns: 2 * SECOND,
            fade_in_ns: SECOND / 8,
            fade_out_ns: SECOND / 4,
        });
        let _ = app.update(Message::ProjectLoaded(Ok((
            project.clone(),
            None,
            None,
            None,
        ))));
        let Some(Status::Loading(read)) = app.studio.assets.states.get(&old) else {
            panic!("no probe")
        };
        let read = *read;
        let _ = app.update(Message::StudioAsset(Event::Loaded(
            read,
            old.clone(),
            Err(Failure::Missing),
        )));

        let cancelled = start(&mut app, &old);
        let _ = app.update(Message::StudioAsset(Event::Picked(cancelled, Ok(None))));
        finish(
            &mut app,
            cancelled,
            new,
            2 * SECOND,
            Ok(Data::Music(3 * SECOND)),
        );
        let stale = start(&mut app, &old);
        let fresh = start(&mut app, &old);
        finish(
            &mut app,
            stale,
            new,
            2 * SECOND,
            Ok(Data::Music(3 * SECOND)),
        );
        finish(
            &mut app,
            fresh,
            new,
            2 * SECOND,
            Err(Failure::Unreadable("no audio".into())),
        );
        let short = start(&mut app, &old);
        finish(&mut app, short, new, 2 * SECOND, Ok(Data::Music(SECOND)));
        assert_eq!(app.studio.project.as_ref(), Some(&project));
        assert!(app.studio.unsaved().is_none());
        assert!(!app.studio.history.can_undo());

        let valid = start(&mut app, &old);
        finish(
            &mut app,
            valid,
            new,
            2 * SECOND,
            Ok(Data::Music(3 * SECOND)),
        );
        let changed = app.studio.unsaved().unwrap();
        let mut expected = project.clone();
        expected.creative.background_audio.as_mut().unwrap().path = new.into();
        assert_eq!(changed, expected);
        assert_eq!(app.studio.music_ns, Some(3 * SECOND));
        let _ = app.update(Message::StudioUndo);
        assert!(app.studio.unsaved().is_none());
        assert!(!app.studio.history.can_undo(), "exactly one edit");
        assert_eq!(
            app.studio.music_ns, None,
            "no duration from the replaced file"
        );
        let _ = app.update(Message::StudioRedo);
        let _ = app.keep_project();
        assert_eq!(app.studio.saving.as_ref(), Some(&expected));
        let _ = app.update(Message::StudioSaved(Ok(())));
        assert!(app.studio.unsaved().is_none());

        // An old load/picker must not populate the cache or edit a new project with the same path.
        let _ = app.update(Message::EditClip("other.mp4".into()));
        let mut other = project;
        other.media = "other.mp4".into();
        let _ = app.update(Message::ProjectLoaded(Ok((
            other.clone(),
            None,
            None,
            None,
        ))));
        let _ = app.update(Message::StudioAsset(Event::Loaded(
            read,
            old.clone(),
            Ok(Data::Music(99)),
        )));
        finish(
            &mut app,
            valid,
            new,
            2 * SECOND,
            Ok(Data::Music(3 * SECOND)),
        );
        assert_eq!(app.studio.project.as_ref(), Some(&other));
        assert_eq!(app.studio.music_ns, None);
        assert!(app.studio.unsaved().is_none());

        let Some(Status::Loading(read)) = app.studio.assets.states.get(&old) else {
            panic!("no probe")
        };
        let read = *read;
        let _ = app.update(Message::StudioAsset(Event::Loaded(
            read,
            old.clone(),
            Err(Failure::Missing),
        )));
        let restored = start(&mut app, &old);
        finish(
            &mut app,
            restored,
            old.path(),
            2 * SECOND,
            Ok(Data::Music(3 * SECOND)),
        );
        assert_eq!(app.studio.music_ns, Some(3 * SECOND));
        assert!(
            app.studio.unsaved().is_none(),
            "restored in place needs no path edit"
        );
        assert!(!app.studio.history.can_undo());
    }

    #[test]
    fn renamed_gapless_music_relinks_at_its_full_saved_duration() {
        let root = std::env::temp_dir().join(format!("lith-gapless-{}", std::process::id()));
        fs::create_dir(&root).unwrap();
        for (ext, bytes) in [
            (
                "mp3",
                include_bytes!("../../../testdata/relink/silence.mp3").as_slice(),
            ),
            (
                "opus",
                include_bytes!("../../../testdata/relink/silence.opus").as_slice(),
            ),
        ] {
            let original = root.join(format!("original.{ext}"));
            fs::write(&original, bytes).unwrap();
            let saved_end = library::music_ns(&original, 0).unwrap();
            let source = Source::Music(original.clone());
            let moved = root.join(format!("moved.{ext}"));
            fs::rename(original, &moved).unwrap();
            assert!(
                matches!(inspect(&source, &moved, saved_end, true), Ok(Data::Music(ns)) if ns == saved_end)
            );
            assert!(inspect(&source, &moved, saved_end + 1, true).is_err());
            // The MP3 still advertises its original duration in its Xing header.
            // Neither that header nor a partial Opus stream may mask missing data.
            fs::write(&moved, &bytes[..bytes.len() * 2 / 3]).unwrap();
            assert!(inspect(&source, &moved, saved_end, true).is_err());
        }
        fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn inspect_rejects_bad_contents_and_checks_real_audio_trim() {
        let root = std::env::temp_dir().join(format!("lith-asset-probe-{}", std::process::id()));
        fs::create_dir(&root).unwrap();
        let picture = Source::Picture("lost.bmp".into());
        let music = Source::Music("lost.wav".into());
        for (source, name, input, args) in [
            (
                &picture,
                "new.bmp",
                "color=c=red:s=16x16:d=0.1",
                vec!["-frames:v", "1"],
            ),
            (&music, "new.wav", "sine=frequency=880:duration=1", vec![]),
        ] {
            let path = root.join(name);
            let mut cmd = crate::platform::background_tool("ffmpeg");
            cmd.args(["-v", "error", "-f", "lavfi", "-i", input])
                .args(args)
                .arg(&path);
            assert!(
                crate::platform::media_output(&mut cmd, Duration::from_secs(10))
                    .unwrap()
                    .status
                    .success()
            );
            assert!(inspect(source, &path, SECOND, true).is_ok());
            assert!(
                inspect(
                    if source == &music { &picture } else { &music },
                    &path,
                    0,
                    true
                )
                .is_err()
            );
        }
        let audio = root.join("new.wav");
        assert!(inspect(&music, &audio, SECOND + 1, true).is_err());
        for (name, source, bytes) in [
            ("corrupt.wav", &music, vec![0; 128]),
            ("wrong.m4a", &music, fs::read(root.join("new.bmp")).unwrap()),
            ("wrong.gif", &picture, fs::read(&audio).unwrap()),
        ] {
            let path = root.join(name);
            fs::write(&path, bytes).unwrap();
            assert!(
                matches!(inspect(source, &path, 0, true), Err(Failure::Unreadable(_))),
                "{name}"
            );
        }
        assert!(matches!(
            inspect(&picture, &root, 0, true),
            Err(Failure::Unreadable(_))
        ));
        assert!(matches!(
            inspect(&music, &root.join("gone.wav"), 0, true),
            Err(Failure::Missing)
        ));
        fs::remove_dir_all(root).unwrap();
    }
}
