//! Studio's timeline: film, sound, titles and music over one ruler, edited by dragging.

use super::motion::{Glide, SMOOTH};
use super::{Message, style};
use crate::studio::creative::Overlay;
use crate::studio::edit::{self, Draft, Edge, Grip, Rules, span};
use crate::studio::framing::{DIM, Framing, Layout};
use crate::studio::{Project, TimelineClip};
use iced::advanced::text::Paragraph as _;
use iced::alignment::Vertical;
use iced::keyboard::{self, key::Named};
use iced::mouse;
use iced::widget::canvas::{self, Event, Frame, Geometry, Image, Path, Stroke, Text};
use iced::widget::image::Handle;
use iced::widget::text::Alignment;
use iced::widget::{column, container, image as picture, responsive, space, stack};
use iced::{Color, Element, Length, Point, Rectangle, Renderer, Size, Theme, Vector, window};
use std::collections::HashMap;
use std::path::PathBuf;
use std::time::Instant;

pub use crate::studio::edit::{LAST_FRAME, Selected};

pub const RULER: f32 = 30.0;
pub const FILM: f32 = 66.0;
pub const SOUND: f32 = 46.0;
pub const TITLE: f32 = 34.0;
pub const LANE_GAP: f32 = 8.0;
/// Space before zero, so that the first handle and the playhead can be grabbed.
const EDGE: f32 = 16.0;
const HANDLE: f32 = 13.0;
/// How far the pointer travels before a press becomes a drag.
const DRAG: f32 = 5.0;
/// How close to something an edge snaps to it.
const REACH: f32 = 8.0;
/// Near the sides of the timeline a drag scrolls it, at most this many pixels per second.
const MARGIN: f32 = 32.0;
const SCROLL: f32 = 1100.0;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum LaneKind {
    Film,
    Sound(u32),
    Overlay(usize),
    Music,
}

pub struct Lane {
    pub kind: LaneKind,
    pub top: f32,
    pub height: f32,
}

/// The project's lanes from top to bottom.
pub fn lanes(project: &Project) -> Vec<Lane> {
    let sound = project
        .audio_tracks
        .iter()
        .map(|track| (LaneKind::Sound(track.stream), SOUND));
    let overlays =
        (0..project.creative.overlays.len()).map(|index| (LaneKind::Overlay(index), TITLE));
    let music = project
        .creative
        .background_audio
        .iter()
        .map(|_| (LaneKind::Music, TITLE));
    let mut top = RULER;
    overlays
        .chain([(LaneKind::Film, FILM)])
        .chain(sound)
        .chain(music)
        .map(|(kind, height)| {
            let lane = Lane { kind, top, height };
            top += height + LANE_GAP;
            lane
        })
        .collect()
}

pub fn height(project: &Project) -> f32 {
    lanes(project)
        .last()
        .map_or(RULER, |lane| lane.top + lane.height + LANE_GAP)
}

#[derive(Clone, Copy)]
pub struct Timeline<'a> {
    /// The project as it was before anything was dragged.
    pub project: &'a Project,
    /// What it becomes if the pointer lets go now.
    pub draft: Option<&'a Draft>,
    /// Counts drags that were kept, with the order that the last one gave the parts.
    pub landed: &'a (u64, Vec<usize>),
    /// Pictures spread evenly over the source clip.
    pub film: &'a [Handle],
    /// Loudness of each sound track over the source, 0 to 1.
    pub waves: &'a [(u32, Vec<f32>)],
    pub selected: Selected,
    /// More things that move and go together with the selected one.
    pub also: &'a [Selected],
    pub playhead: u64,
    pub music_ns: u64,
    pub editable: bool,
    pub modifiers: keyboard::Modifiers,
    /// The film and the sound of other videos on the timeline.
    pub extras: &'a HashMap<PathBuf, (Vec<Handle>, Vec<f32>)>,
    /// Where a file that is held over the timeline would go.
    pub over: Option<u64>,
    /// How far the timeline is scrolled, and how much of it can be seen.
    pub view: (f32, f32),
}

/// Times to pixels and back.
#[derive(Clone, Copy)]
struct Scale {
    span: f64,
    width: f32,
}

impl Scale {
    fn factor(self) -> f64 {
        f64::from(self.width - 2.0 * EDGE) / self.span.max(1.0)
    }

    fn x(self, time: f64) -> f32 {
        EDGE + (time * self.factor()) as f32
    }

    /// May lie before zero, because a part can be extended beyond the left edge.
    fn time(self, x: f32) -> i64 {
        (f64::from(x - EDGE) / self.factor()) as i64
    }
}

/// Where parts are on their way to their places. Both layers of the timeline follow the same
/// clock, so they always agree.
#[derive(Default)]
pub struct Motion {
    /// The start of each part in seconds, in the order of the project before the drag.
    starts: Vec<Glide>,
    span: Option<Glide>,
    landed: u64,
}

impl Motion {
    /// Move everything until `now`. Returns whether it needs another frame.
    fn follow(&mut self, line: &Timeline<'_>, now: Instant) -> bool {
        let seconds = |ns: i64| ns as f32 / 1e9;
        let (landed, order) = line.landed;
        if std::mem::replace(&mut self.landed, *landed) != *landed {
            // The project now has the order of the draft, so keep each part's own movement.
            self.starts = order
                .iter()
                .filter_map(|before| self.starts.get(*before).copied())
                .collect();
        }
        let clips = &line.shown().clips;
        let still = self.starts.len() != clips.len();
        self.starts.resize(clips.len(), Glide::default());
        let mut moving = false;
        for (index, clip) in clips.iter().enumerate() {
            let mut target = clip.position_ns as i64;
            let (mut before, mut held) = (index, false);
            if let Some(draft) = line.draft {
                before = draft.order[index];
                target += draft.shift;
                held = draft.frame.is_some();
                if draft.carried.contains(&index) {
                    held = true;
                    target = line.project.clips[before].position_ns as i64 + draft.carry;
                }
            }
            let start = &mut self.starts[before];
            if held || still {
                *start = Glide::new(seconds(target));
            } else {
                moving |= start.toward(seconds(target), SMOOTH, now);
            }
        }
        // The scale stays while something is dragged, or it would slip from under the pointer.
        let target = seconds(line.duration() as i64);
        moving
            | self
                .span
                .get_or_insert(Glide::new(target))
                .toward(target, SMOOTH, now)
    }

    fn scale(&self, line: &Timeline<'_>, width: f32) -> Scale {
        let span = self
            .span
            .map_or(line.duration() as f64, |span| f64::from(span.value) * 1e9);
        Scale { span, width }
    }

    /// Left and right side of a part, by its place in what is shown.
    fn part(&self, line: &Timeline<'_>, index: usize, scale: Scale) -> Option<(f32, f32)> {
        let clip = line.shown().clips.get(index)?;
        let before = line.draft.map_or(index, |draft| draft.order[index]);
        let start = self
            .starts
            .get(before)
            .map_or(clip.position_ns as f64, |start| {
                f64::from(start.value) * 1e9
            });
        Some((scale.x(start), scale.x(start + clip.length_ns() as f64)))
    }
}

#[derive(Debug, Clone, Copy, PartialEq)]
enum Held {
    Playhead,
    /// Pressed, but not yet moved far enough to be a drag.
    Pressed(Grip, Point),
    Dragged(Grip),
}

#[derive(Default)]
pub struct Touch {
    held: Option<Held>,
    motion: Motion,
    /// When a drag near the side last scrolled the timeline.
    scrolled: Option<Instant>,
    /// Where on the timeline the drag was worked out last.
    at: f32,
}

impl<'a> Timeline<'a> {
    pub fn view(self, width: f32) -> Element<'a, Message> {
        let height = height(self.project);
        // Pictures are drawn above shapes, so handles need a layer of their own.
        stack![
            canvas::Canvas::new(Media(self)).width(width).height(height),
            canvas::Canvas::new(self).width(width).height(height),
        ]
        .into()
    }

    fn shown(&self) -> &'a Project {
        self.draft.map_or(self.project, |draft| &draft.project)
    }

    fn duration(&self) -> u64 {
        self.project.timeline_duration_ns().max(1)
    }

    fn selection(&self) -> Vec<Selected> {
        match self.draft {
            Some(draft) => draft.selected.clone(),
            None => [&[self.selected], self.also].concat(),
        }
    }

    /// What the pointer would pick up at a position, if it is not the playhead, and what a press
    /// there selects.
    fn grab(&self, at: Point, scale: Scale) -> (Option<Grip>, Option<Selected>) {
        let time = scale.time(at.x).max(0) as u64;
        let lane = lanes(self.project)
            .into_iter()
            .find(|lane| (lane.top..lane.top + lane.height).contains(&at.y));
        let target = match lane.map(|lane| lane.kind) {
            None => return (None, None),
            Some(LaneKind::Sound(stream)) => return (None, Some(Selected::Sound(stream))),
            Some(LaneKind::Overlay(index)) => Selected::Overlay(index),
            Some(LaneKind::Music) => Selected::Music,
            Some(LaneKind::Film) => {
                let selected = matches!(self.selected, Selected::Part(_)) && self.also.is_empty();
                // Handles reach a little beyond the part they belong to.
                if selected && self.edge(self.selected, at.x, scale).is_some() {
                    self.selected
                } else {
                    let clips = &self.project.clips;
                    let part = clips
                        .iter()
                        .position(|clip| (clip.position_ns..clip.end_ns()).contains(&time));
                    match part {
                        Some(part) => Selected::Part(part),
                        None => return (None, None),
                    }
                }
            }
        };
        let trimmable = self.also.is_empty()
            && (self.selected == target || !matches!(target, Selected::Part(_)));
        let edge = self.edge(target, at.x, scale).filter(|_| trimmable);
        let inside =
            span(self.project, target).is_some_and(|(from, to)| (from..to).contains(&time));
        let edge = match edge {
            Some(edge) => edge,
            None if inside => Edge::Whole,
            None => return (None, None),
        };
        let grip = Grip {
            target,
            edge,
            at: time,
        };
        (self.editable.then_some(grip), Some(target))
    }

    /// The end of something that the pointer is on.
    fn edge(&self, target: Selected, x: f32, scale: Scale) -> Option<Edge> {
        let (start, end) = span(self.project, target)?;
        let near = |edge: u64, inward: f32| {
            let offset = (x - scale.x(edge as f64)) * inward;
            (-6.0..HANDLE + 3.0).contains(&offset)
        };
        if near(start, 1.0) {
            Some(Edge::Start)
        } else if near(end, -1.0) {
            Some(Edge::End)
        } else {
            None
        }
    }

    /// Footage beyond the edge that is being trimmed, which dragging outwards brings back.
    fn hidden(&self, motion: &Motion, scale: Scale) -> Option<((f32, f32), TimelineClip)> {
        let draft = self.draft?;
        let (Selected::Part(index), Some(frame)) = (*draft.selected.first()?, draft.frame) else {
            return None;
        };
        let clip = draft.project.clips.get(index)?;
        let (left, right) = motion.part(self, index, scale)?;
        let (from, to) = if frame == clip.source_in_ns {
            (0, clip.source_in_ns)
        } else {
            (clip.source_out_ns, self.project.source(clip).1)
        };
        let start = frame == clip.source_in_ns;
        let neighbour = if start {
            index > 0
        } else {
            index + 1 < draft.project.clips.len()
        };
        // Beside another part a glimpse is enough, or it would cover the whole part.
        let most = if neighbour { 96.0 } else { f32::INFINITY };
        let size = (((to - from) as f64 * scale.factor()) as f32).min(most);
        let length = (f64::from(size) / scale.factor()) as u64;
        let (from, to) = if start {
            (to.saturating_sub(length), to)
        } else {
            (from, (from + length).min(to))
        };
        let sides = if start {
            (left - size, left)
        } else {
            (right, right + size)
        };
        let hidden = TimelineClip {
            position_ns: 0,
            source_in_ns: from,
            source_out_ns: to,
            extra: clip.extra.clone(),
        };
        Some((sides, hidden))
    }

    /// The time of the source at the edge that is being trimmed, and where to write it.
    fn bubble(&self, motion: &Motion, scale: Scale) -> Option<(f32, u64)> {
        let draft = self.draft?;
        let (Selected::Part(index), Some(frame)) = (*draft.selected.first()?, draft.frame) else {
            return None;
        };
        let clip = draft.project.clips.get(index)?;
        let (left, right) = motion.part(self, index, scale)?;
        let (edge, at) = if frame == clip.source_in_ns {
            (left, clip.source_in_ns)
        } else {
            (right, clip.source_out_ns)
        };
        Some((edge.clamp(44.0, (scale.width - 44.0).max(44.0)), at))
    }

    fn dragged(&self, grip: Grip, x: f32, scale: Scale) -> Draft {
        let snaps = self.project.snap && !self.modifiers.alt();
        let rules = Rules {
            reach: if snaps {
                (f64::from(REACH) / scale.factor()) as u64
            } else {
                0
            },
            playhead: self.playhead,
            music_ns: self.music_ns,
        };
        let selected = [&[self.selected], self.also].concat();
        edit::drag(self.project, &selected, grip, scale.time(x), &rules)
    }

    /// How fast a drag at this place scrolls the timeline, in pixels per second.
    fn pull(&self, x: f32, width: f32) -> f32 {
        let (offset, visible) = self.view;
        let (left, right) = (x - offset, offset + visible - x);
        if left < MARGIN && offset > 0.5 {
            -SCROLL * ((MARGIN - left) / MARGIN).min(1.0)
        } else if right < MARGIN && offset + visible < width - 0.5 {
            SCROLL * ((MARGIN - right) / MARGIN).min(1.0)
        } else {
            0.0
        }
    }
}

fn rounded(x: f32, y: f32, width: f32, height: f32, radius: f32) -> Path {
    Path::rounded_rectangle(
        Point::new(x, y),
        Size::new(width.max(0.0), height),
        radius.min(width.max(0.0) / 2.0).into(),
    )
}

fn label(content: String, position: Point, align_x: Alignment, color: Color) -> Text {
    Text {
        content,
        position,
        align_x,
        align_y: Vertical::Center,
        color,
        size: style::TINY.into(),
        font: style::MEDIUM,
        ..Text::default()
    }
}

/// Everything under the handles: film frames and sound.
struct Media<'a>(Timeline<'a>);

impl Media<'_> {
    /// Footage of the source between two sides of a lane.
    fn film(
        &self,
        frame: &mut Frame,
        lane: &Lane,
        sides: (f32, f32),
        clip: &TimelineClip,
        opacity: f32,
    ) {
        let (left, right) = sides;
        let film = match &clip.extra {
            None => self.0.film,
            Some(extra) => self
                .0
                .extras
                .get(&extra.path)
                .map_or(&[][..], |(film, _)| film),
        };
        if film.is_empty() || right <= left {
            return;
        }
        let duration = self.0.project.source(clip).1.max(1) as f64;
        // Pictures are only clipped to this area, so it must not reach beyond the timeline.
        let (from, to) = (left.max(0.0), right.min(frame.width()));
        if to <= from {
            return;
        }
        let area = Rectangle::new(
            Point::new(from, lane.top),
            Size::new((to - from).max(1.0), lane.height),
        );
        frame.with_clip(area, |frame| {
            let tile = lane.height * 16.0 / 9.0;
            let mut x = left;
            while x < right {
                let part = f64::from(((x + tile / 2.0).min(right) - left) / (right - left));
                let at = clip.source_in_ns as f64 + part * clip.length_ns() as f64;
                let picture = (at / duration * film.len() as f64) as usize;
                let mut picture =
                    Image::new(film[picture.min(film.len() - 1)].clone()).opacity(opacity);
                // Applied to the clip region, which rounds the whole part.
                picture.border_radius = style::RADIUS.into();
                let size = Size::new(tile, lane.height);
                frame.draw_image(Rectangle::new(Point::new(x, lane.top), size), picture);
                x += tile;
            }
        });
    }

    fn part(
        &self,
        frame: &mut Frame,
        theme: &Theme,
        lane: &Lane,
        sides: (f32, f32),
        clip: &TimelineClip,
        opacity: f32,
    ) {
        let line = &self.0;
        let background = theme.extended_palette().background;
        // A hairline of air between parts.
        let (left, right) = (sides.0 + 1.0, sides.1 - 1.0);
        let shape = rounded(left, lane.top, right - left, lane.height, style::RADIUS);
        let LaneKind::Sound(stream) = lane.kind else {
            frame.fill(&shape, background.strong.color.scale_alpha(opacity));
            self.film(frame, lane, (left, right), clip, opacity);
            return;
        };
        let track = line
            .project
            .audio_tracks
            .iter()
            .find(|track| track.stream == stream);
        let muted = track.is_none_or(|track| track.muted || track.volume == 0);
        let volume = track.map_or(1.0, |track| f32::from(track.volume) / 100.0);
        let (fill, ink) = if muted {
            (
                background.neutral.color,
                style::muted(theme).scale_alpha(0.4),
            )
        } else {
            (style::accent(theme).scale_alpha(0.2), style::accent(theme))
        };
        frame.fill(&shape, fill.scale_alpha(opacity));
        let peaks = match &clip.extra {
            None => line
                .waves
                .iter()
                .find(|(wave, _)| *wave == stream)
                .map(|(_, peaks)| peaks),
            // Other videos are heard on one track only.
            Some(extra) => line
                .extras
                .get(&extra.path)
                .map(|(_, peaks)| peaks)
                .filter(|_| {
                    let track = line.project.extra_track();
                    track.is_some_and(|track| track.stream == stream)
                }),
        };
        let Some(peaks) = peaks.filter(|peaks| !peaks.is_empty()) else {
            return;
        };
        let duration = line.project.source(clip).1.max(1) as f64;
        let place = |x: f32| {
            let part = f64::from((x - left) / (right - left));
            let at = clip.source_in_ns as f64 + part * clip.length_ns() as f64;
            (at / duration * peaks.len() as f64) as usize
        };
        let last = peaks.len();
        let mut x = left + 6.0;
        while x < right - 6.0 {
            let (from, to) = (place(x), place(x + 5.0));
            let peak = peaks[from.min(last - 1)..to.clamp(from + 1, last.max(from + 1)).min(last)]
                .iter()
                .fold(0.0_f32, |loudest, peak| loudest.max(*peak));
            let size = (peak * volume * (lane.height - 12.0)).clamp(3.0, lane.height - 10.0);
            let y = lane.top + (lane.height - size) / 2.0;
            frame.fill(&rounded(x, y, 3.0, size, 1.5), ink.scale_alpha(opacity));
            x += 5.0;
        }
    }
}

impl<M> canvas::Program<M> for Media<'_> {
    type State = Motion;

    fn update(
        &self,
        motion: &mut Motion,
        event: &Event,
        _: Rectangle,
        _: mouse::Cursor,
    ) -> Option<canvas::Action<M>> {
        let Event::Window(window::Event::RedrawRequested(now)) = event else {
            return None;
        };
        motion
            .follow(&self.0, *now)
            .then(canvas::Action::request_redraw)
    }

    fn draw(
        &self,
        motion: &Motion,
        renderer: &Renderer,
        theme: &Theme,
        bounds: Rectangle,
        _: mouse::Cursor,
    ) -> Vec<Geometry> {
        let line = &self.0;
        let mut frame = Frame::new(renderer, bounds.size());
        let width = bounds.width;
        let scale = motion.scale(line, width);
        let clips = &line.shown().clips;
        let carried = |index: &usize| {
            line.draft
                .is_some_and(|draft| draft.carried.contains(index))
        };
        for lane in lanes(line.project) {
            if matches!(lane.kind, LaneKind::Overlay(_) | LaneKind::Music) {
                let background = theme.extended_palette().background.base.color;
                let size = width - 2.0 * EDGE;
                frame.fill(
                    &rounded(EDGE, lane.top, size, lane.height, style::RADIUS),
                    background.scale_alpha(0.5),
                );
                continue;
            }
            for (index, clip) in clips.iter().enumerate() {
                if carried(&index) {
                    // The place it would take, under the copy that follows the pointer.
                    let start = scale.x(clip.position_ns as f64);
                    let sides = (start, scale.x(clip.end_ns() as f64));
                    self.part(&mut frame, theme, &lane, sides, clip, 0.25);
                } else if let Some(sides) = motion.part(line, index, scale) {
                    self.part(&mut frame, theme, &lane, sides, clip, 1.0);
                }
            }
            if lane.kind == LaneKind::Film
                && let Some((sides, hidden)) = line.hidden(motion, scale)
            {
                // The layer above shades it.
                self.film(&mut frame, &lane, sides, &hidden, 1.0);
            }
            for index in (0..clips.len()).filter(carried) {
                if let Some(sides) = motion.part(line, index, scale) {
                    self.part(&mut frame, theme, &lane, sides, &clips[index], 0.8);
                }
            }
        }
        vec![frame.into_geometry()]
    }
}

impl canvas::Program<Message> for Timeline<'_> {
    type State = Touch;

    fn update(
        &self,
        touch: &mut Touch,
        event: &Event,
        bounds: Rectangle,
        cursor: mouse::Cursor,
    ) -> Option<canvas::Action<Message>> {
        let scale = touch.motion.scale(self, bounds.width);
        let drag = |touch: &mut Touch, grip: Grip, x: f32| {
            touch.at = x;
            let draft = self.dragged(grip, x, scale);
            canvas::Action::publish(Message::StudioDrag(Some(Box::new(draft))))
        };
        let scrub = |x: f32, select| Message::StudioScrub(scale.time(x).max(0) as u64, select);
        match event {
            Event::Mouse(mouse::Event::ButtonPressed(mouse::Button::Left)) => {
                let at = cursor.position_in(bounds)?;
                let (grip, select) = self.grab(at, scale);
                let message = match (grip, select) {
                    (Some(grip), Some(target))
                        if self.modifiers.command() && grip.edge == Edge::Whole =>
                    {
                        touch.held = None;
                        Message::StudioAlso(target)
                    }
                    (Some(grip), Some(target)) => {
                        touch.held = Some(if grip.edge == Edge::Whole {
                            Held::Pressed(grip, at)
                        } else {
                            Held::Dragged(grip)
                        });
                        if self.selection().contains(&target) {
                            return Some(canvas::Action::request_redraw().and_capture());
                        }
                        Message::StudioSelect(target)
                    }
                    (_, select) => {
                        touch.held = Some(Held::Playhead);
                        scrub(at.x, select)
                    }
                };
                Some(canvas::Action::publish(message).and_capture())
            }
            Event::Mouse(mouse::Event::CursorMoved { .. }) => {
                let at = cursor.position()? - Vector::new(bounds.x, bounds.y);
                let action = match touch.held? {
                    Held::Playhead => {
                        touch.at = at.x;
                        canvas::Action::publish(scrub(at.x, None))
                    }
                    Held::Pressed(grip, from) if from.distance(at) > DRAG => {
                        touch.held = Some(Held::Dragged(grip));
                        drag(touch, grip, at.x)
                    }
                    Held::Pressed(..) => return Some(canvas::Action::capture()),
                    Held::Dragged(grip) => drag(touch, grip, at.x),
                };
                Some(action.and_capture())
            }
            Event::Mouse(mouse::Event::ButtonReleased(mouse::Button::Left)) => {
                let message = match touch.held.take()? {
                    Held::Playhead => Message::StudioSeekReleased,
                    Held::Pressed(grip, _) => Message::StudioClick(grip.target, grip.at),
                    Held::Dragged(_) => Message::StudioDrop,
                };
                Some(canvas::Action::publish(message).and_capture())
            }
            Event::Keyboard(keyboard::Event::KeyPressed {
                key: keyboard::Key::Named(Named::Escape),
                ..
            }) if matches!(touch.held, Some(Held::Pressed(..) | Held::Dragged(_))) => {
                touch.held = None;
                Some(canvas::Action::publish(Message::StudioDrag(None)).and_capture())
            }
            Event::Window(window::Event::RedrawRequested(now)) => {
                let moving = touch.motion.follow(self, *now);
                let x = cursor.position().map(|at| at.x - bounds.x);
                let held = touch.held.filter(|held| !matches!(held, Held::Pressed(..)));
                if let (Some(held), Some(x)) = (held, x)
                    && touch.scrolled != Some(*now)
                {
                    let pull = self.pull(x, bounds.width);
                    let since = touch.scrolled.map_or(0.0, |at| {
                        now.saturating_duration_since(at).as_secs_f32().min(0.05)
                    });
                    touch.scrolled = (pull != 0.0).then_some(*now);
                    // The timeline moved under a resting pointer, so what is held goes along.
                    if (x - touch.at).abs() > 0.5 && pull != 0.0 && since > 0.0 {
                        touch.at = x;
                        return Some(match held {
                            Held::Dragged(grip) => drag(touch, grip, x),
                            _ => canvas::Action::publish(scrub(x, None)),
                        });
                    }
                    if pull != 0.0 {
                        let step = pull * since.max(0.008);
                        return Some(canvas::Action::publish(Message::StudioScroll(step)));
                    }
                }
                moving.then(canvas::Action::request_redraw)
            }
            _ => None,
        }
    }

    fn draw(
        &self,
        touch: &Touch,
        renderer: &Renderer,
        theme: &Theme,
        bounds: Rectangle,
        _: mouse::Cursor,
    ) -> Vec<Geometry> {
        let mut frame = Frame::new(renderer, bounds.size());
        let (accent, muted) = (style::accent(theme), style::muted(theme));
        let text = theme.palette().text;
        let width = bounds.width;
        let scale = touch.motion.scale(self, width);
        let project = self.shown();
        let selection = self.selection();

        // The ruler, with a small mark between two times.
        let bubble = self.bubble(&touch.motion, scale);
        let covered: &[(f32, f32)] = &match bubble {
            Some((x, _)) => [(x, 60.0)],
            None => [(scale.x(self.playhead as f64), 24.0)],
        };
        let step = tick_step(scale.span / 1e9, width);
        for tick in 0.. {
            let at = (f64::from(tick) * step / 2.0 * 1e9) as u64;
            if at as f64 > scale.span {
                break;
            }
            let x = scale.x(at as f64);
            let hidden = covered.iter().any(|(over, size)| (x - over).abs() < *size);
            if tick % 2 == 0 && hidden {
                // The playhead or the bubble lies over this time.
            } else if tick % 2 == 0 {
                let words = ruler_words(at, step);
                // The first and the last time stay inside the ruler.
                let align = if tick == 0 {
                    Alignment::Left
                } else if x > width - 24.0 {
                    Alignment::Right
                } else {
                    Alignment::Center
                };
                frame.fill_text(label(words, Point::new(x, 12.0), align, muted));
            } else {
                frame.fill(
                    &Path::circle(Point::new(x, 12.0), 1.5),
                    muted.scale_alpha(0.6),
                );
            }
        }

        for lane in lanes(project) {
            let (target, words, color) = match lane.kind {
                LaneKind::Film => continue,
                LaneKind::Sound(stream) => {
                    if self.selected == Selected::Sound(stream) {
                        let outline = rounded(
                            EDGE,
                            lane.top + 1.0,
                            width - 2.0 * EDGE,
                            lane.height - 2.0,
                            style::RADIUS,
                        );
                        frame.stroke(
                            &outline,
                            Stroke::default().with_width(2.0).with_color(accent),
                        );
                    }
                    continue;
                }
                LaneKind::Overlay(index) => match &project.creative.overlays[index] {
                    Overlay::Text(title) => (
                        Selected::Overlay(index),
                        title.text.replace('\n', " "),
                        style::TITLE_TRACK,
                    ),
                    Overlay::Image(image) => (
                        Selected::Overlay(index),
                        file_name(&image.path),
                        style::PICTURE_TRACK,
                    ),
                },
                LaneKind::Music => (
                    Selected::Music,
                    project
                        .creative
                        .background_audio
                        .as_ref()
                        .map_or_else(String::new, |audio| file_name(&audio.path)),
                    style::MUSIC_TRACK,
                ),
            };
            let Some((start, end)) = span(project, target) else {
                continue;
            };
            let (left, right) = (scale.x(start as f64), scale.x(end as f64));
            frame.fill(
                &rounded(left, lane.top, right - left, lane.height, style::RADIUS),
                color,
            );
            let dark = Color::from_rgb8(0x24, 0x18, 0x3d);
            if selection.contains(&target) {
                frame.stroke(
                    &rounded(
                        left + 1.0,
                        lane.top + 1.0,
                        right - left - 2.0,
                        lane.height - 2.0,
                        13.0,
                    ),
                    Stroke::default().with_width(2.5).with_color(text),
                );
                for x in [left + 6.0, right - 9.0] {
                    frame.fill(
                        &rounded(x, lane.top + lane.height / 2.0 - 7.0, 3.0, 14.0, 1.5),
                        dark.scale_alpha(0.7),
                    );
                }
            }
            let inside = Rectangle::new(
                Point::new(left + 16.0, lane.top),
                Size::new((right - left - 32.0).max(0.0), lane.height),
            );
            frame.with_clip(inside, |frame| {
                let mut words = label(
                    words,
                    Point::new(left + 16.0, lane.top + lane.height / 2.0),
                    Alignment::Left,
                    dark,
                );
                words.max_width = f32::INFINITY;
                frame.fill_text(words);
            });
        }

        self.draw_parts(&mut frame, touch, &selection, theme, scale);

        let guide = self.draft.and_then(|draft| draft.guide);
        if let Some(guide) = guide.or(self.over) {
            let x = scale.x(guide as f64);
            let size = Size::new(3.0, bounds.height - RULER + LANE_GAP);
            let line =
                Path::rounded_rectangle(Point::new(x - 1.5, RULER - LANE_GAP), size, 1.5.into());
            frame.fill(&line, style::accent(theme));
        }

        // The playhead goes over everything it cuts through.
        if self.draft.is_none_or(|draft| draft.frame.is_none()) {
            let x = scale.x(self.playhead as f64);
            frame.fill(
                &rounded(x - 1.25, 16.0, 2.5, bounds.height - 16.0, 1.25),
                text,
            );
            // A drop, pointing at the frame under it.
            let head = Path::new(|path| {
                path.move_to(Point::new(x, 30.0));
                path.quadratic_curve_to(Point::new(x - 9.0, 20.0), Point::new(x - 8.0, 11.0));
                path.quadratic_curve_to(Point::new(x - 7.0, 3.0), Point::new(x, 3.0));
                path.quadratic_curve_to(Point::new(x + 7.0, 3.0), Point::new(x + 8.0, 11.0));
                path.quadratic_curve_to(Point::new(x + 9.0, 20.0), Point::new(x, 30.0));
                path.close();
            });
            frame.fill(&head, text);
        }
        vec![frame.into_geometry()]
    }

    fn mouse_interaction(
        &self,
        touch: &Touch,
        bounds: Rectangle,
        cursor: mouse::Cursor,
    ) -> mouse::Interaction {
        let grip = match touch.held {
            Some(Held::Playhead) => return mouse::Interaction::Pointer,
            Some(Held::Pressed(grip, _) | Held::Dragged(grip)) => grip,
            None => {
                let Some(at) = cursor.position_in(bounds) else {
                    return mouse::Interaction::default();
                };
                let scale = touch.motion.scale(self, bounds.width);
                match self.grab(at, scale).0 {
                    Some(grip) => grip,
                    None => return mouse::Interaction::Pointer,
                }
            }
        };
        match (grip.edge, touch.held) {
            (Edge::Whole, Some(_)) => mouse::Interaction::Grabbing,
            (Edge::Whole, None) => mouse::Interaction::Grab,
            _ => mouse::Interaction::ResizingHorizontally,
        }
    }
}

impl Timeline<'_> {
    /// The frame around each selected part, with a handle at each end if it is the only one.
    fn draw_parts(
        &self,
        frame: &mut Frame,
        touch: &Touch,
        selection: &[Selected],
        theme: &Theme,
        scale: Scale,
    ) {
        let Some(film) = lanes(self.project)
            .into_iter()
            .find(|lane| lane.kind == LaneKind::Film)
        else {
            return;
        };
        let accent = style::accent(theme);
        if let Some(((left, right), _)) = self.hidden(&touch.motion, scale) {
            let shade = theme.extended_palette().background.weakest.color;
            frame.fill_rectangle(
                Point::new(left, film.top),
                Size::new(right - left, film.height),
                shade.scale_alpha(0.68),
            );
        }
        for target in selection {
            let Selected::Part(index) = *target else {
                continue;
            };
            let Some((left, right)) = touch.motion.part(self, index, scale) else {
                continue;
            };
            frame.stroke(
                &rounded(
                    left + 1.5,
                    film.top + 1.5,
                    right - left - 3.0,
                    film.height - 3.0,
                    13.0,
                ),
                Stroke::default().with_width(3.0).with_color(accent),
            );
            let carried = self.draft.is_some_and(|draft| !draft.carried.is_empty());
            if !self.editable || selection.len() > 1 || carried {
                continue;
            }
            let grip = style::on_accent(theme);
            for x in [left, right - HANDLE] {
                frame.fill(&rounded(x, film.top, HANDLE, film.height, 6.5), accent);
                let middle = film.top + film.height / 2.0;
                frame.fill(
                    &rounded(x + HANDLE / 2.0 - 1.5, middle - 10.0, 3.0, 20.0, 1.5),
                    grip,
                );
            }
            if let Some((x, at)) = self.bubble(&touch.motion, scale) {
                frame.fill(&rounded(x - 38.0, 1.0, 76.0, 24.0, 12.0), accent);
                let words = precise(at as f64 / 1e9);
                frame.fill_text(label(words, Point::new(x, 13.0), Alignment::Center, grip));
            }
        }
    }
}

fn file_name(path: &std::path::Path) -> String {
    path.file_name()
        .unwrap_or_default()
        .to_string_lossy()
        .into()
}

/// Seconds between two times on the ruler, at least 80 pixels apart.
fn tick_step(duration: f64, width: f32) -> f64 {
    let most = f64::from(width / 80.0).max(1.0);
    [0.5, 1.0, 2.0, 5.0, 10.0, 15.0, 30.0, 60.0, 120.0, 300.0]
        .into_iter()
        .find(|step| duration / step <= most)
        .unwrap_or(600.0)
}

/// A time on the ruler. Times less than a second apart need tenths to differ.
fn ruler_words(at_ns: u64, step: f64) -> String {
    let mut words = style::clock(at_ns as f64 / 1e9);
    if step < 1.0 {
        words += &format!(".{}", at_ns / 100_000_000 % 10);
    }
    words
}

/// A position in a clip to a hundredth of a second.
pub fn precise(seconds: f64) -> String {
    let hundredths = (seconds.max(0.0) * 100.0).round() as u64;
    format!(
        "{}:{:02}.{:02}",
        hundredths / 6000,
        hundredths / 100 % 60,
        hundredths % 100
    )
}

/// Loudness per column of FFmpeg's waveform picture, whose bars are centered on its middle row.
pub fn peaks(pixels: &[u8], width: usize, height: usize) -> Vec<f32> {
    (0..width)
        .map(|x| {
            let drawn = (0..height)
                .filter(|y| pixels[(y * width + x) * 4 + 3] > 0)
                .count();
            drawn as f32 / height as f32
        })
        .collect()
}

/// Titles and pictures over the video, dragged to where they should be.
pub struct Placement<'a> {
    pub project: &'a Project,
    pub playhead: u64,
    pub selected: Selected,
    /// Width and height of the finished video.
    pub video: (u32, u32),
    /// The video in another shape, where it can be dragged to the side that should be seen.
    pub framing: Option<(Layout, Framing)>,
    /// Pictures that were loaded for overlays, with their width and height.
    pub pictures: &'a std::collections::HashMap<std::path::PathBuf, (Handle, u32, u32)>,
    /// Whether the video underneath already shows the overlays.
    pub rendered: bool,
    pub editable: bool,
    /// Whether what is moved snaps to the middle and the sides of the video.
    pub snap: bool,
}

/// What the pointer holds on the video.
#[derive(Clone, Copy)]
enum Grasp {
    /// An overlay, and where in it the pointer holds.
    Whole(usize, Vector),
    /// The video itself, where the pointer took it and how it was framed then.
    Picture { from: Point, x: u16, y: u16 },
    /// A corner of an overlay that had this size and place when it was picked up. The opposite
    /// corner stays where it is.
    Corner {
        index: usize,
        area: Rectangle,
        size: u16,
        right: bool,
        bottom: bool,
    },
}

#[derive(Default)]
pub struct Hold {
    grasp: Option<Grasp>,
    /// The upright and the level line that an overlay is lined up with.
    guides: (Option<f32>, Option<f32>),
}

/// Move `start` so that a side or the middle of something `size` long lies exactly on that of the
/// video, if one is close. Returns the line they share.
fn line_up(start: f32, size: f32, video: (f32, f32)) -> (f32, Option<f32>) {
    let (from, length) = video;
    [0.0, 0.5, 1.0]
        .into_iter()
        .map(|part| (from + part * length, from + part * length - part * size))
        .filter(|(_, wanted)| (wanted - start).abs() <= REACH)
        .min_by(|(_, one), (_, two)| (one - start).abs().total_cmp(&(two - start).abs()))
        .map_or((start, None), |(line, wanted)| (wanted, Some(line)))
}

/// The size of text in the window's font. Exported text uses the same font.
pub fn measure(content: &str, size: f32) -> Size {
    <Renderer as iced::advanced::text::Renderer>::Paragraph::with_text(iced::advanced::Text {
        content,
        bounds: Size::INFINITE,
        size: size.into(),
        line_height: iced::advanced::text::LineHeight::default(),
        font: style::FONT,
        align_x: Alignment::Left,
        align_y: Vertical::Top,
        shaping: iced::advanced::text::Shaping::Advanced,
        wrapping: iced::advanced::text::Wrapping::None,
    })
    .min_bounds()
}

impl<'a> Placement<'a> {
    pub fn view(self) -> Element<'a, Message> {
        canvas::Canvas::new(self)
            .width(Length::Fill)
            .height(Length::Fill)
            .into()
    }

    /// The video's own area inside the black stage.
    fn picture(&self, size: Size) -> Rectangle {
        picture_area(size, self.video)
    }

    /// How large one pixel of the finished video's text is shown.
    fn text_scale(&self, video: Rectangle) -> f32 {
        video.width.min(video.height) / self.video.0.min(self.video.1).max(1) as f32
    }

    /// The framing, if there is a side of the picture that dragging could bring into view.
    fn pannable(&self) -> Option<(Layout, Framing)> {
        self.framing.filter(|(layout, _)| {
            self.editable
                && (layout.from.width < layout.source.0 || layout.from.height < layout.source.1)
        })
    }

    /// Where an overlay lies, if it is shown at the playhead.
    fn area(&self, index: usize, video: Rectangle) -> Option<Rectangle> {
        let (start, end, x, y, size) = match self.project.creative.overlays.get(index)? {
            Overlay::Text(title) => {
                let font = f32::from(title.font_size) * self.text_scale(video);
                let size = measure(&title.text, font);
                (title.start_ns, title.end_ns, title.x, title.y, size)
            }
            Overlay::Image(image) => {
                let width = f32::from(image.width) / 10_000.0 * video.width;
                let ratio = self
                    .pictures
                    .get(&image.path)
                    .map_or(1.0, |(_, width, height)| {
                        *height as f32 / (*width).max(1) as f32
                    });
                (
                    image.start_ns,
                    image.end_ns,
                    image.x,
                    image.y,
                    Size::new(width, width * ratio),
                )
            }
        };
        (start..=end).contains(&self.playhead).then(|| {
            let place = |value: u16, length: f32| f32::from(value) / 10_000.0 * length;
            Rectangle::new(
                Point::new(
                    video.x + place(x, video.width),
                    video.y + place(y, video.height),
                ),
                size,
            )
        })
    }
}

/// Where the framing goes when the picture is dragged by `moved` on a video shown `width` wide.
fn panned(layout: Layout, (x, y): (u16, u16), moved: Vector, width: f32) -> (u16, u16) {
    let shown = width / layout.size.0.max(1) as f32;
    let along = |part: u16, moved: f32, source: u32, from: u32, to: u32| {
        let spare = source.saturating_sub(from);
        if spare == 0 {
            return part;
        }
        // Pulling the picture to the right brings what is on its left into view.
        let pixels = moved / (shown * to as f32 / from.max(1) as f32);
        let part = f32::from(part) - pixels / spare as f32 * 10_000.0;
        part.clamp(0.0, 10_000.0).round() as u16
    };
    let Layout {
        source, from, to, ..
    } = layout;
    (
        along(x, moved.x, source.0, from.width, to.width),
        along(y, moved.y, source.1, from.height, to.height),
    )
}

/// The video as it lies in another shape, under the titles and pictures.
pub struct Backdrop {
    pub layout: Layout,
    pub image: Handle,
    /// Width and height of the video that the image shows, if it has black borders around it.
    pub content: Option<(u32, u32)>,
}

impl Backdrop {
    /// Laid out with widgets, because not every renderer clips a picture drawn on a canvas.
    pub fn view<'a>(self) -> Element<'a, Message> {
        responsive(move |stage| {
            let (video, window, image) = self.places(stage);
            let at = |area: Rectangle, content: Element<'a, Message>| {
                container(container(content).width(area.width).height(area.height))
                    .padding(iced::Padding::ZERO.top(area.y).left(area.x))
            };
            let black: Element<'_, Message> = match self.soft() {
                Some(soft) => picture(soft)
                    .content_fit(iced::ContentFit::Fill)
                    .width(Length::Fill)
                    .height(Length::Fill)
                    .into(),
                None => container(space().width(Length::Fill).height(Length::Fill))
                    .style(|_| container::Style::default().background(Color::BLACK))
                    .into(),
            };
            let mut layers = stack![at(video, black)]
                .width(Length::Fill)
                .height(Length::Fill);
            if let (Some(seen), Handle::Rgba { width, .. }) =
                (window.intersection(&image), &self.image)
            {
                // The part of the image that falls into the window, in its own pixels.
                let pixel = image.width / (*width).max(1) as f32;
                let region = Rectangle {
                    x: ((seen.x - image.x) / pixel).round() as u32,
                    y: ((seen.y - image.y) / pixel).round() as u32,
                    width: (seen.width / pixel).round().max(1.0) as u32,
                    height: (seen.height / pixel).round().max(1.0) as u32,
                };
                let picture = picture(self.image.clone())
                    .crop(region)
                    .content_fit(iced::ContentFit::Fill)
                    .width(Length::Fill)
                    .height(Length::Fill);
                // The software renderer clips a picture only to its layer, which a stack
                // opens for all but its first child.
                let clipped =
                    stack![space().width(Length::Fill).height(Length::Fill), picture].clip(true);
                layers = layers.push(at(seen, clipped.into()));
            }
            layers.into()
        })
        .into()
    }

    /// The soft background's few pixels, taken from the image as FFmpeg takes them from the
    /// video: averaged, dimmed, and left for the window to stretch.
    fn soft(&self) -> Option<Handle> {
        let (area, (across, down)) = self.layout.soft?;
        let Handle::Rgba {
            width,
            height,
            pixels,
            ..
        } = &self.image
        else {
            return None;
        };
        let source = Size::new(self.layout.source.0 as f32, self.layout.source.1 as f32);
        let content = self.content.unwrap_or(self.layout.source);
        // Where the video lies in the source's shape and in the image, borders in both.
        let seen = picture_area(source, content);
        let inside = picture_area(Size::new(*width as f32, *height as f32), content);
        let sample = |x: f32, y: f32| {
            let (x, y) = ((x - seen.x) / seen.width, (y - seen.y) / seen.height);
            if !(0.0..1.0).contains(&x) || !(0.0..1.0).contains(&y) {
                return [0; 3];
            }
            let x = ((inside.x + x * inside.width) as u32).min(width - 1);
            let y = ((inside.y + y * inside.height) as u32).min(height - 1);
            let at = ((y * width + x) * 4) as usize;
            [pixels[at], pixels[at + 1], pixels[at + 2]]
        };
        const TAKEN: u32 = 8;
        let mut few = Vec::with_capacity((across * down * 4) as usize);
        for row in 0..down {
            for column in 0..across {
                let mut sum = [0_u32; 3];
                for step in 0..TAKEN * TAKEN {
                    let part = |at: u32, step: u32, count: u32| {
                        (at as f32 + (step as f32 + 0.5) / TAKEN as f32) / count as f32
                    };
                    let x = area.x as f32 + part(column, step % TAKEN, across) * area.width as f32;
                    let y = area.y as f32 + part(row, step / TAKEN, down) * area.height as f32;
                    for (sum, value) in sum.iter_mut().zip(sample(x, y)) {
                        *sum += u32::from(value);
                    }
                }
                few.push(sum.map(|sum| f64::from(sum) / f64::from(TAKEN * TAKEN) * DIM));
            }
        }
        Some(stretched(&few, (across, down)))
    }

    /// Where the finished video's black lies on a stage of this size, the part of it that shows
    /// the source, and where the whole image goes so that just that part is seen.
    fn places(&self, stage: Size) -> (Rectangle, Rectangle, Rectangle) {
        let Layout {
            source,
            size,
            from,
            to,
            ..
        } = self.layout;
        let video = picture_area(stage, size);
        let shown = video.width / size.0.max(1) as f32;
        let window = Rectangle::new(
            Point::new(video.x + to.x as f32 * shown, video.y + to.y as f32 * shown),
            Size::new(to.width as f32 * shown, to.height as f32 * shown),
        );
        let across = window.width / from.width.max(1) as f32;
        let down = window.height / from.height.max(1) as f32;
        let whole = Rectangle::new(
            Point::new(
                window.x - from.x as f32 * across,
                window.y - from.y as f32 * down,
            ),
            Size::new(source.0 as f32 * across, source.1 as f32 * down),
        );
        let Handle::Rgba { width, height, .. } = self.image else {
            return (video, window, whole);
        };
        let Some(content) = self.content else {
            return (video, window, whole);
        };
        // The video lies inside the source's shape, and inside the image, with borders in both.
        let seen = picture_area(whole.size(), content);
        let inside = picture_area(Size::new(width as f32, height as f32), content);
        let scale = seen.width / inside.width.max(1.0);
        let image = Rectangle::new(
            Point::new(
                whole.x + seen.x - inside.x * scale,
                whole.y + seen.y - inside.y * scale,
            ),
            Size::new(width as f32 * scale, height as f32 * scale),
        );
        (video, window, image)
    }
}

/// Stretched here as FFmpeg's bilinear scaler does it, most of the way: the software renderer
/// rounds the place of a picture to whole pixels of it, which shows when those are large.
fn stretched(few: &[[f64; 3]], (across, down): (u32, u32)) -> Handle {
    const TIMES: u32 = 16;
    // The two of the few on either side of a new pixel's middle, and how far it is between them.
    let between = |at: u32, count: u32| {
        let at = (f64::from(at) + 0.5) / f64::from(TIMES) - 0.5;
        let at = at.clamp(0.0, f64::from(count - 1));
        (at as u32, (at as u32 + 1).min(count - 1), at - at.floor())
    };
    let (width, height) = (across * TIMES, down * TIMES);
    let mut pixels = Vec::with_capacity((width * height * 4) as usize);
    for y in 0..height {
        let (top, bottom, under) = between(y, down);
        for x in 0..width {
            let (left, right, over) = between(x, across);
            let of = |row: u32, column: u32| few[(row * across + column) as usize];
            let corners = [
                of(top, left),
                of(top, right),
                of(bottom, left),
                of(bottom, right),
            ];
            for channel in 0..3 {
                let [a, b, c, d] = corners.map(|corner| corner[channel]);
                let (upper, lower) = (a + (b - a) * over, c + (d - c) * over);
                pixels.push((upper + (lower - upper) * under).round() as u8);
            }
            pixels.push(255);
        }
    }
    Handle::from_rgba(width, height, pixels)
}

/// The corners to pull at, and whether each is on the right and at the bottom.
fn corners(area: Rectangle) -> [(Point, bool, bool); 4] {
    let area = area.expand(4.0);
    [(false, false), (true, false), (false, true), (true, true)].map(|(right, bottom)| {
        let x = area.x + if right { area.width } else { 0.0 };
        let y = area.y + if bottom { area.height } else { 0.0 };
        (Point::new(x, y), right, bottom)
    })
}

/// What `area` becomes when one corner is pulled to `at`, keeping its shape and the opposite
/// corner, and how much larger it is.
fn resized(
    area: Rectangle,
    (right, bottom): (bool, bool),
    at: Point,
    video: Rectangle,
) -> (Rectangle, f32) {
    let side = |far: bool, start: f32, size: f32| if far { start } else { start + size };
    let fixed = Point::new(
        side(right, area.x, area.width),
        side(bottom, area.y, area.height),
    );
    let (width, height) = (area.width.max(1.0), area.height.max(1.0));
    let sign = |far: bool| if far { 1.0 } else { -1.0 };
    let pull = at - fixed;
    let along = pull.x * sign(right) * width + pull.y * sign(bottom) * height;
    // Positions cannot lie outside the video on the left or at the top.
    let room = |far: bool, from: f32, size: f32| if far { f32::INFINITY } else { from / size };
    let most = room(right, fixed.x - video.x, width).min(room(bottom, fixed.y - video.y, height));
    let least = 12.0 / width.max(height);
    let factor = (along / (width * width + height * height))
        .min(most)
        .max(least);
    let size = Size::new(width * factor, height * factor);
    let start = Point::new(
        if right { fixed.x } else { fixed.x - size.width },
        if bottom {
            fixed.y
        } else {
            fixed.y - size.height
        },
    );
    (Rectangle::new(start, size), factor)
}

impl Placement<'_> {
    /// The corner handle of the selected overlay under the pointer.
    fn corner(&self, at: Point, video: Rectangle) -> Option<Grasp> {
        let Selected::Overlay(index) = self.selected else {
            return None;
        };
        let area = self.area(index, video).filter(|_| self.editable)?;
        let (_, right, bottom) = corners(area)
            .into_iter()
            .find(|(corner, ..)| corner.distance(at) < 11.0)?;
        let size = match self.project.creative.overlays.get(index)? {
            Overlay::Text(title) => title.font_size,
            Overlay::Image(image) => image.width,
        };
        Some(Grasp::Corner {
            index,
            area,
            size,
            right,
            bottom,
        })
    }
}

impl canvas::Program<Message> for Placement<'_> {
    type State = Hold;

    fn update(
        &self,
        hold: &mut Hold,
        event: &Event,
        bounds: Rectangle,
        cursor: mouse::Cursor,
    ) -> Option<canvas::Action<Message>> {
        let video = self.picture(bounds.size());
        // Positions are kept in ten-thousandths of the video, and always a little inside it.
        let part =
            |value: f32, length: f32| ((value / length).clamp(0.0, 0.98) * 10_000.0).round() as u16;
        match event {
            Event::Mouse(mouse::Event::ButtonPressed(mouse::Button::Left)) => {
                let at = cursor.position_in(bounds)?;
                if let Some(corner) = self.corner(at, video) {
                    hold.grasp = Some(corner);
                    return Some(canvas::Action::capture());
                }
                // The overlay drawn last is on top.
                let overlay = (0..self.project.creative.overlays.len())
                    .rev()
                    .filter_map(|index| Some((index, self.area(index, video)?)))
                    .find(|(_, area)| area.expand(6.0).contains(at));
                let Some((index, area)) = overlay else {
                    let (_, framing) = self.pannable().filter(|_| video.contains(at))?;
                    let (x, y) = (framing.x, framing.y);
                    hold.grasp = Some(Grasp::Picture { from: at, x, y });
                    return Some(canvas::Action::capture());
                };
                if self.editable {
                    hold.grasp = Some(Grasp::Whole(index, at - area.position()));
                }
                let select = Message::StudioSelect(Selected::Overlay(index));
                Some(canvas::Action::publish(select).and_capture())
            }
            Event::Mouse(mouse::Event::CursorMoved { .. }) => {
                let at = cursor.position()? - Vector::new(bounds.x, bounds.y);
                let message = match hold.grasp? {
                    Grasp::Picture { from, x, y } => {
                        let (layout, _) = self.pannable()?;
                        let (x, y) = panned(layout, (x, y), at - from, video.width);
                        Message::StudioPan(x, y)
                    }
                    Grasp::Whole(index, grip) => {
                        let mut to = at - grip;
                        hold.guides = (None, None);
                        if self.snap {
                            let size = self.area(index, video)?.size();
                            let (x, upright) = line_up(to.x, size.width, (video.x, video.width));
                            let (y, level) = line_up(to.y, size.height, (video.y, video.height));
                            to = Point::new(x, y);
                            hold.guides = (upright, level);
                        }
                        let (x, y) = (
                            part(to.x - video.x, video.width),
                            part(to.y - video.y, video.height),
                        );
                        Message::StudioPlace(index, x, y, None)
                    }
                    Grasp::Corner {
                        index,
                        area,
                        size,
                        right,
                        bottom,
                    } => {
                        let (area, factor) = resized(area, (right, bottom), at, video);
                        let size = (f32::from(size) * factor).round().max(1.0) as u16;
                        let (x, y) = (
                            part(area.x - video.x, video.width),
                            part(area.y - video.y, video.height),
                        );
                        Message::StudioPlace(index, x, y, Some(size))
                    }
                };
                Some(canvas::Action::publish(message).and_capture())
            }
            Event::Mouse(mouse::Event::ButtonReleased(mouse::Button::Left)) => {
                hold.grasp.take()?;
                hold.guides = (None, None);
                Some(canvas::Action::publish(Message::StudioPlaced).and_capture())
            }
            _ => None,
        }
    }

    fn draw(
        &self,
        hold: &Hold,
        renderer: &Renderer,
        theme: &Theme,
        bounds: Rectangle,
        _: mouse::Cursor,
    ) -> Vec<Geometry> {
        let mut frame = Frame::new(renderer, bounds.size());
        let video = self.picture(bounds.size());
        // The edge of the finished video, which black bars would hide on the black stage.
        if self.framing.is_some() {
            frame.stroke(
                &Path::rectangle(video.position(), video.size()),
                Stroke::default()
                    .with_width(1.0)
                    .with_color(style::on_picture(theme).scale_alpha(0.25)),
            );
        }
        frame.with_clip(video, |frame| {
            for (index, overlay) in self.project.creative.overlays.iter().enumerate() {
                let Some(area) = self.area(index, video) else {
                    continue;
                };
                match overlay {
                    _ if self.rendered => {}
                    Overlay::Text(title) => frame.fill_text(Text {
                        content: title.text.clone(),
                        position: area.position(),
                        color: Color::WHITE,
                        size: (f32::from(title.font_size) * self.text_scale(video)).into(),
                        font: style::FONT,
                        ..Text::default()
                    }),
                    Overlay::Image(image) => {
                        if let Some((picture, ..)) = self.pictures.get(&image.path) {
                            let picture = Image::new(picture.clone())
                                .opacity(f32::from(image.opacity) / 100.0);
                            frame.draw_image(area, picture);
                        }
                    }
                }
                if self.selected == Selected::Overlay(index) {
                    frame.stroke(
                        &Path::rounded_rectangle(
                            area.expand(4.0).position(),
                            area.expand(4.0).size(),
                            8.0.into(),
                        ),
                        Stroke::default()
                            .with_width(2.5)
                            .with_color(style::accent(theme)),
                    );
                }
            }
            let accent = style::accent(theme);
            if let Some(x) = hold.guides.0 {
                let size = Size::new(2.0, video.height);
                frame.fill_rectangle(Point::new(x - 1.0, video.y), size, accent);
            }
            if let Some(y) = hold.guides.1 {
                let size = Size::new(video.width, 2.0);
                frame.fill_rectangle(Point::new(video.x, y - 1.0), size, accent);
            }
        });
        // Handles stay visible at the very edge of the video.
        if let Selected::Overlay(index) = self.selected
            && self.editable
            && let Some(area) = self.area(index, video)
        {
            for (corner, ..) in corners(area) {
                frame.fill(&Path::circle(corner, 7.0), style::accent(theme));
                frame.fill(&Path::circle(corner, 4.0), Color::WHITE);
            }
        }
        vec![frame.into_geometry()]
    }

    fn mouse_interaction(
        &self,
        hold: &Hold,
        bounds: Rectangle,
        cursor: mouse::Cursor,
    ) -> mouse::Interaction {
        let resizing = |right: bool, bottom: bool| {
            if right == bottom {
                mouse::Interaction::ResizingDiagonallyDown
            } else {
                mouse::Interaction::ResizingDiagonallyUp
            }
        };
        let video = self.picture(bounds.size());
        let corner = cursor
            .position_in(bounds)
            .and_then(|at| self.corner(at, video));
        match hold.grasp.or(corner) {
            Some(Grasp::Whole(..) | Grasp::Picture { .. }) => {
                return mouse::Interaction::Grabbing;
            }
            Some(Grasp::Corner { right, bottom, .. }) => return resizing(right, bottom),
            None => {}
        }
        let over = cursor.position_in(bounds).is_some_and(|at| {
            (0..self.project.creative.overlays.len())
                .filter_map(|index| self.area(index, video))
                .any(|area| area.expand(6.0).contains(at))
        });
        if over
            || (self.pannable().is_some()
                && cursor
                    .position_in(bounds)
                    .is_some_and(|at| video.contains(at)))
        {
            mouse::Interaction::Grab
        } else {
            mouse::Interaction::default()
        }
    }
}

/// The time at a place on a timeline of this width.
pub fn time_at(project: &Project, x: f32, width: f32) -> u64 {
    let span = project.timeline_duration_ns().max(1) as f64;
    Scale { span, width }.time(x).max(0) as u64
}

/// The video's own area in a stage of this size.
pub fn picture_area(size: Size, video: (u32, u32)) -> Rectangle {
    let ratio = video.0.max(1) as f32 / video.1.max(1) as f32;
    let (width, height) = if size.width / size.height > ratio {
        (size.height * ratio, size.height)
    } else {
        (size.width, size.width / ratio)
    };
    Rectangle::new(
        Point::new((size.width - width) / 2.0, (size.height - height) / 2.0),
        Size::new(width, height),
    )
}

/// Names of the lanes, lined up with the timeline beside them.
pub fn heads<'a>(
    project: &'a Project,
    head: impl Fn(LaneKind) -> Element<'a, Message>,
) -> Element<'a, Message> {
    let mut names = column![iced::widget::space().height(RULER - LANE_GAP)].spacing(LANE_GAP);
    for lane in lanes(project) {
        names = names.push(
            container(head(lane.kind))
                .width(Length::Fill)
                .center_y(lane.height),
        );
    }
    names.into()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::studio::TimelineClip;
    use crate::studio::creative::{Creative, TextOverlay};

    const S: u64 = 1_000_000_000;

    fn project() -> Project {
        let clip = |position_ns, source_in_ns, source_out_ns| TimelineClip {
            position_ns,
            source_in_ns,
            source_out_ns,
            extra: None,
        };
        Project {
            version: 1,
            media: "clip.mp4".into(),
            duration_ns: 30 * S,
            clips: vec![clip(0, 5 * S, 9 * S), clip(4 * S, 12 * S, 18 * S)],
            magnet: true,
            snap: true,
            master_volume: 100,
            audio_tracks: Vec::new(),
            creative: Creative {
                overlays: vec![Overlay::Text(TextOverlay {
                    text: "Clutch".into(),
                    start_ns: S,
                    end_ns: 3 * S,
                    x: 0,
                    y: 0,
                    font_size: 40,
                })],
                background_audio: None,
            },
            framing: None,
            export: Default::default(),
        }
    }

    static NEVER: (u64, Vec<usize>) = (0, Vec::new());

    fn line(project: &Project, selected: Selected) -> Timeline<'_> {
        Timeline {
            project,
            draft: None,
            landed: &NEVER,
            film: &[],
            waves: &[],
            selected,
            also: &[],
            playhead: 0,
            music_ns: u64::MAX,
            editable: true,
            modifiers: keyboard::Modifiers::empty(),
            view: (0.0, 1000.0),
            extras: Box::leak(Box::default()),
            over: None,
        }
    }

    /// Ten seconds over 1000 pixels.
    const AREA: Rectangle = Rectangle {
        x: 0.0,
        y: 0.0,
        width: 1000.0 + 2.0 * EDGE,
        height: 300.0,
    };

    fn at(seconds: f32, y: f32) -> Point {
        Point::new(EDGE + seconds * 100.0, y)
    }

    /// Send one event and return the message it published.
    fn send(line: &Timeline<'_>, touch: &mut Touch, event: Event, to: Point) -> Option<Message> {
        use canvas::Program;
        let cursor = mouse::Cursor::Available(to);
        line.update(touch, &event, AREA, cursor)?.into_inner().0
    }

    const PRESS: Event = Event::Mouse(mouse::Event::ButtonPressed(mouse::Button::Left));
    const RELEASE: Event = Event::Mouse(mouse::Event::ButtonReleased(mouse::Button::Left));

    fn moved(to: Point) -> Event {
        Event::Mouse(mouse::Event::CursorMoved { position: to })
    }

    #[test]
    fn handles_belong_to_the_selected_part_and_the_middle_moves() {
        let project = project();
        let scale = Scale {
            span: 10.0 * S as f64,
            width: AREA.width,
        };
        let film = lanes(&project)[1].top + 10.0;
        let grab = |line: &Timeline<'_>, seconds| {
            let (grip, select) = line.grab(at(seconds, film), scale);
            (grip.map(|grip| grip.edge), select)
        };
        let one = line(&project, Selected::Part(1));
        let part = |index| Some(Selected::Part(index));
        assert_eq!(grab(&one, 4.02), (Some(Edge::Start), part(1)));
        assert_eq!(grab(&one, 9.98), (Some(Edge::End), part(1)));
        assert_eq!(grab(&one, 0.02), (Some(Edge::Whole), part(0)));
        // Several things at once only move.
        let both = Timeline {
            also: &[Selected::Part(0)],
            ..one
        };
        assert_eq!(grab(&both, 9.98), (Some(Edge::Whole), part(1)));
        let exporting = Timeline {
            editable: false,
            ..one
        };
        assert_eq!(grab(&exporting, 2.0), (None, part(0)));
        assert_eq!(one.grab(at(2.0, 5.0), scale), (None, None), "the ruler");
    }

    #[test]
    fn a_press_becomes_a_drag_only_when_the_pointer_travels() {
        let project = project();
        let line = line(&project, Selected::Part(0));
        let film = lanes(&project)[1].top + 10.0;
        let mut touch = Touch::default();
        let (from, near, far) = (at(2.0, film), at(2.04, film), at(6.0, film));
        assert!(send(&line, &mut touch, PRESS, from).is_none());
        assert!(send(&line, &mut touch, moved(near), near).is_none());
        let click = send(&line, &mut touch, RELEASE, near);
        assert!(
            matches!(click, Some(Message::StudioClick(Selected::Part(0), time)) if time.abs_diff(2 * S) < S / 1000)
        );
        send(&line, &mut touch, PRESS, from);
        let Some(Message::StudioDrag(Some(draft))) = send(&line, &mut touch, moved(far), far)
        else {
            panic!("no drag");
        };
        assert_eq!(draft.order, [1, 0]);
        // Escape ends it, and letting go afterwards does nothing.
        let escape = Event::Keyboard(keyboard::Event::KeyPressed {
            key: keyboard::Key::Named(Named::Escape),
            modified_key: keyboard::Key::Named(Named::Escape),
            physical_key: keyboard::key::Physical::Code(keyboard::key::Code::Escape),
            location: keyboard::Location::Standard,
            modifiers: keyboard::Modifiers::empty(),
            text: None,
            repeat: false,
        });
        let cancelled = send(&line, &mut touch, escape, far);
        assert!(matches!(cancelled, Some(Message::StudioDrag(None))));
        assert!(send(&line, &mut touch, RELEASE, far).is_none());
        // With Ctrl it is added to what is selected instead.
        let adding = Timeline {
            modifiers: keyboard::Modifiers::COMMAND,
            ..line
        };
        let added = send(&adding, &mut touch, PRESS, far);
        assert!(matches!(
            added,
            Some(Message::StudioAlso(Selected::Part(1)))
        ));
        assert!(touch.held.is_none());
    }

    #[test]
    fn alt_and_the_switch_turn_snapping_off() {
        let project = project();
        let title = Selected::Overlay(0);
        let line = Timeline {
            playhead: 5 * S,
            ..line(&project, title)
        };
        let scale = Scale {
            span: 10.0 * S as f64,
            width: AREA.width,
        };
        let grip = Grip {
            target: title,
            edge: Edge::Whole,
            at: 2 * S,
        };
        // Its end comes to 4.95 seconds, five pixels before the playhead.
        let end = |line: &Timeline<'_>| {
            let draft = line.dragged(grip, at(3.95, 0.0).x, scale);
            span(&draft.project, title).unwrap().1
        };
        assert_eq!(end(&line), 5 * S);
        let alt = Timeline {
            modifiers: keyboard::Modifiers::ALT,
            ..line
        };
        assert!(end(&alt).abs_diff(4_950_000_000) < S / 1000);
        let off = Project {
            snap: false,
            ..project.clone()
        };
        let off = Timeline {
            project: &off,
            ..line
        };
        assert!(end(&off) < 5 * S);
    }

    #[test]
    fn neighbours_glide_while_what_is_held_follows_at_once() {
        let project = project();
        let before = line(&project, Selected::Part(0));
        let start = Instant::now();
        let later = |ms| start + std::time::Duration::from_millis(ms);
        let mut motion = Motion::default();
        assert!(!motion.follow(&before, start), "at rest it draws nothing");
        let grip = Grip {
            target: Selected::Part(0),
            edge: Edge::Whole,
            at: S,
        };
        let draft = edit::drag(
            &project,
            &[Selected::Part(0)],
            grip,
            6 * S as i64,
            &Rules {
                reach: 0,
                playhead: 0,
                music_ns: 0,
            },
        );
        let during = Timeline {
            draft: Some(&draft),
            ..before
        };
        assert!(motion.follow(&during, start));
        assert!(motion.follow(&during, later(60)));
        assert_eq!(motion.starts[0].value, 5.0, "held");
        let neighbour = motion.starts[1].value;
        assert!(neighbour > 0.0 && neighbour < 4.0, "{neighbour}");
        // Let go: every part goes on from where it was seen, under its new number.
        let landed = (1, draft.order.clone());
        let after = Timeline {
            project: &draft.project,
            landed: &landed,
            ..before
        };
        assert!(motion.follow(&after, later(60)));
        assert_eq!(motion.starts[1].value, 5.0);
        assert!((motion.starts[0].value - neighbour).abs() < 0.01);
        assert!(!(0..60).fold(true, |_, step| motion.follow(&after, later(76 + step * 16))));
        assert_eq!((motion.starts[0].value, motion.starts[1].value), (0.0, 6.0));
    }

    #[test]
    fn a_drag_near_the_side_scrolls_only_if_there_is_more() {
        let project = project();
        let line = Timeline {
            view: (200.0, 400.0),
            ..line(&project, Selected::Part(0))
        };
        assert_eq!(line.pull(400.0, 1000.0), 0.0);
        assert!(line.pull(595.0, 1000.0) > 0.0);
        assert!(line.pull(205.0, 1000.0) < 0.0);
        assert_eq!(line.pull(5000.0, 1000.0), SCROLL);
        assert_eq!(line.pull(595.0, 600.0), 0.0, "this is the end");
    }

    #[test]
    fn a_corner_keeps_the_shape_and_the_opposite_corner() {
        let video = Rectangle::new(Point::new(100.0, 0.0), Size::new(1000.0, 600.0));
        let area = Rectangle::new(Point::new(300.0, 200.0), Size::new(200.0, 100.0));
        let (larger, factor) = resized(area, (true, true), Point::new(700.0, 400.0), video);
        assert_eq!(
            (larger.position(), larger.size()),
            (area.position(), Size::new(400.0, 200.0))
        );
        assert_eq!(factor, 2.0);
        let (larger, _) = resized(area, (false, false), Point::new(100.0, 100.0), video);
        assert_eq!((larger.x, larger.y, larger.width), (100.0, 100.0, 400.0));
        // The top left corner cannot leave the video, and nothing disappears.
        let (most, _) = resized(area, (false, false), Point::new(-900.0, -900.0), video);
        assert!((most.x - 100.0).abs() < 0.01 && most.y >= 0.0, "{most:?}");
        let (least, _) = resized(area, (true, true), Point::new(0.0, 0.0), video);
        assert!((least.width - 12.0).abs() < 0.01);
    }

    #[test]
    fn exported_text_lies_where_the_preview_shows_it() {
        for font in style::FONT_FILES {
            let mut system = iced::advanced::graphics::text::font_system()
                .write()
                .unwrap();
            system.load_font(font.into());
        }
        let run = |args: Vec<String>| {
            let mut command = tokio::process::Command::new("ffmpeg");
            command.args(["-v", "error"]).args(args);
            let limit = std::time::Duration::from_secs(20);
            let output = crate::platform::media_output(&mut command, limit).unwrap();
            assert!(output.status.success(), "{output:?}");
            output.stdout
        };
        let dir = std::env::temp_dir().join(format!("lith-text-{}", std::process::id()));
        std::fs::create_dir(&dir).unwrap();
        let media = dir.join("clip.mp4");
        let black = "-f lavfi -i color=black:s=640x360:r=30:d=2 -c:v libx264 -pix_fmt yuv420p";
        let mut args: Vec<String> = black.split(' ').map(Into::into).collect();
        args.push(media.to_string_lossy().into());
        run(args);
        let text = "Clutch win\nHello";
        let mut project = project();
        project.media = media;
        project.duration_ns = 2 * S;
        // It starts half a second late, which must be black, and text counts from the start.
        project.magnet = false;
        project.clips = vec![TimelineClip {
            position_ns: S / 2,
            source_in_ns: 0,
            source_out_ns: 2 * S,
            extra: None,
        }];
        project.creative.overlays = vec![Overlay::Text(TextOverlay {
            text: text.into(),
            start_ns: S,
            end_ns: 2 * S,
            x: 1000,
            y: 2000,
            font_size: 60,
        })];
        let exported =
            crate::studio::render(&project, Default::default(), &Default::default(), &|_| {})
                .unwrap();
        let frame = |at: &str| {
            let path = exported.to_string_lossy();
            let args = ["-ss", at, "-i", &path, "-frames:v", "1", "-f", "rawvideo"];
            let args = args.into_iter().chain(["-pix_fmt", "gray", "-"]);
            run(args.map(Into::into).collect())
        };
        let bright = |frame: &[u8]| -> Vec<(usize, usize)> {
            assert_eq!(frame.len(), 640 * 360);
            let lit = frame.iter().enumerate().filter(|(_, value)| **value > 90);
            lit.map(|(at, _)| (at % 640, at / 640)).collect()
        };
        assert!(bright(&frame("0.7")).is_empty());
        let lit = bright(&frame("1.5"));
        let side = |pick: fn(&(usize, usize)) -> usize| {
            let values = lit.iter().map(pick);
            (
                values.clone().min().unwrap() as f32,
                values.max().unwrap() as f32,
            )
        };
        let ((left, right), (top, bottom)) = (side(|at| at.0), side(|at| at.1));
        let size = measure(text, 60.0);
        // Letters keep a little air inside their box, about four pixels after this last one.
        assert!((left - 64.0).abs() < 6.0, "left {left}");
        assert!(
            (right - 64.0 - size.width).abs() < 8.0,
            "right {right}, {size:?}"
        );
        // Capitals are 0.7 high, and the second line's letters stand on its baseline.
        let baseline = 72.0 + 60.0 * 0.9925;
        assert!((top - (baseline - 42.0)).abs() < 5.0, "top {top}");
        assert!((bottom - (baseline + 78.0)).abs() < 4.0, "bottom {bottom}");
        std::fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn overlays_line_up_with_the_middle_and_the_sides() {
        let video = (100.0, 1000.0);
        assert_eq!(line_up(503.0, 200.0, video), (500.0, Some(600.0)));
        assert_eq!(line_up(96.0, 200.0, video), (100.0, Some(100.0)));
        assert_eq!(line_up(895.0, 200.0, video), (900.0, Some(1100.0)));
        assert_eq!(line_up(700.0, 200.0, video), (700.0, None));
    }

    #[test]
    fn overlays_are_placed_on_the_video_not_on_its_black_borders() {
        let project = project();
        let placement = Placement {
            project: &project,
            playhead: 2 * S,
            selected: Selected::Part(0),
            video: (1000, 1000),
            framing: None,
            pictures: &Default::default(),
            rendered: false,
            editable: true,
            snap: true,
        };
        let video = placement.picture(Size::new(1600.0, 900.0));
        assert_eq!((video.x, video.y, video.width), (350.0, 0.0, 900.0));
        assert_eq!(placement.area(0, video).unwrap().x, 350.0);
        let hidden = Placement {
            playhead: 5 * S,
            ..placement
        };
        assert!(hidden.area(0, video).is_none());
    }

    #[test]
    fn dragging_and_the_backdrop_follow_the_framing() {
        use crate::studio::framing::{Aspect, layout};
        let framing = Framing::new(Aspect::Tall);
        let tall = layout((1920, 1080), Some(framing), None);
        // Shown at half size, a drag to the right shows more of the left, up to the end.
        let (x, y) = panned(tall, (5000, 5000), Vector::new(100.0, 40.0), 540.0);
        assert!(x < 5000 && y == 5000, "{x} {y}");
        assert_eq!(
            panned(tall, (5000, 5000), Vector::new(900.0, 0.0), 540.0).0,
            0
        );
        // The preview shows exactly the part that FFmpeg crops.
        let backdrop = Backdrop {
            layout: tall,
            image: Handle::from_rgba(1280, 720, vec![0; 1280 * 720 * 4]),
            content: Some((1920, 1080)),
        };
        let (video, window, image) = backdrop.places(Size::new(1080.0, 960.0));
        assert_eq!((video.x, video.width, video.height), (270.0, 540.0, 960.0));
        assert_eq!(window, video);
        let seen = |at: f32| (at - image.x) / image.width * 1920.0;
        assert!((seen(window.x) - tall.from.x as f32).abs() < 0.5);
        assert!(
            (seen(window.x + window.width) - (tall.from.x + tall.from.width) as f32).abs() < 0.5
        );
    }

    #[test]
    fn the_soft_background_is_the_same_in_the_preview_and_the_export() {
        use crate::studio::framing::{Aspect, layout};
        let dir = std::env::temp_dir().join(format!("lith-soft-{}", std::process::id()));
        std::fs::create_dir(&dir).unwrap();
        let media = dir.join("clip.mp4");
        let run = |args: &str, path: &std::path::Path| {
            let mut command = tokio::process::Command::new("ffmpeg");
            command
                .args(["-v", "error"])
                .args(args.split(' '))
                .arg(path);
            let limit = std::time::Duration::from_secs(20);
            let output = crate::platform::media_output(&mut command, limit).unwrap();
            assert!(output.status.success(), "{output:?}");
        };
        run(
            "-f lavfi -i color=red:s=100x180:r=30:d=1 -f lavfi -i color=lime:s=120x180:r=30:d=1 -f lavfi -i color=blue:s=100x180:r=30:d=1 -filter_complex hstack=inputs=3 -c:v libx264 -pix_fmt yuv420p",
            &media,
        );
        let framing = Framing {
            fit: true,
            blur: true,
            ..Framing::new(Aspect::Square)
        };
        let mut project = crate::studio::Project::open_or_create(media.clone(), S)
            .unwrap()
            .0;
        project.framing = Some(framing);
        let exported =
            crate::studio::render(&project, Default::default(), &Default::default(), &|_| {})
                .unwrap();
        let raw = dir.join("frame.raw");
        run(
            &format!(
                "-i {} -frames:v 1 -pix_fmt rgb24 -f rawvideo",
                exported.display()
            ),
            &raw,
        );
        let frame = std::fs::read(&raw).unwrap();
        assert_eq!(frame.len(), 180 * 180 * 3);
        let decoded = crate::ui::library::preview_at(&media, 0).unwrap();
        let backdrop = Backdrop {
            layout: layout((320, 180), Some(framing), None),
            image: decoded.image,
            content: decoded.size,
        };
        let Some(Handle::Rgba {
            width,
            height,
            pixels,
            ..
        }) = backdrop.soft()
        else {
            panic!("no background");
        };
        assert_eq!((width, height), (384, 384));
        // Points above the picture, at the middle of one of the few pixels each.
        for column in [1, 12, 22] {
            let of = |length: usize, few: usize| (few * 2 + 1) * length / 48;
            let shown = &frame[(of(180, 1) * 180 + of(180, column)) * 3..][..3];
            let few = &pixels[(of(384, 1) * 384 + of(384, column)) * 4..][..3];
            for (one, two) in shown.iter().zip(few) {
                assert!(one.abs_diff(*two) < 24, "{column}: {shown:?} {few:?}");
            }
        }
        // It is there, and dim: red at the left.
        assert!((90..160).contains(&pixels[(8 * 384 + 24) * 4]));
        std::fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn times_and_peaks_read_well() {
        assert_eq!(precise(65.129), "1:05.13");
        // No two marks of a short clip read the same.
        let step = tick_step(5.0, 900.0);
        let marks: Vec<_> = (0..)
            .map(|mark| f64::from(mark) * step)
            .take_while(|at| *at <= 5.0)
            .map(|at| ruler_words((at * 1e9) as u64, step))
            .collect();
        assert!(marks.windows(2).all(|pair| pair[0] != pair[1]), "{marks:?}");
        let mut pixels = vec![0; 2 * 4 * 4];
        for y in 1..3 {
            pixels[(y * 2 + 1) * 4 + 3] = 255;
        }
        assert_eq!(peaks(&pixels, 2, 4), [0.0, 0.5]);
    }
}
