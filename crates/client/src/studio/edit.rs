//! What dragging on the timeline does to a project, and what can be undone. Only times, no pixels.

use super::creative::{BackgroundAudio, Overlay};
use super::{Extra, MAX_TIMELINE_CLIPS, Project, TimelineClip};

/// The shortest new video part or a title trimmed by dragging.
pub const SHORTEST: u64 = 100_000_000;
/// The last frame lies just before the end.
pub const LAST_FRAME: u64 = 34_000_000;
const HISTORY: usize = 50;

/// What the inspector shows and the keys act on.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Selected {
    Part(usize),
    Sound(u32),
    Overlay(usize),
    Music,
}

/// Projects to go back and forth between.
pub struct History<K> {
    undo: Vec<Project>,
    redo: Vec<Project>,
    /// What changed last, so that one gesture is undone in one step.
    last: Option<K>,
}

impl<K> Default for History<K> {
    fn default() -> Self {
        Self {
            undo: Vec::new(),
            redo: Vec::new(),
            last: None,
        }
    }
}

impl<K: PartialEq> History<K> {
    pub fn remember(&mut self, previous: Project) {
        self.undo.push(previous);
        if self.undo.len() > HISTORY {
            self.undo.remove(0);
        }
        self.redo.clear();
        self.last = None;
    }

    /// Remember the project from before a gesture that changes the same thing many times.
    pub fn remember_once(&mut self, previous: &Project, gesture: K) {
        if self.last.as_ref() != Some(&gesture) {
            self.remember(previous.clone());
            self.last = Some(gesture);
        }
    }

    /// The gesture is over, so another one like it is a step of its own.
    pub fn settle(&mut self) {
        self.last = None;
    }

    pub fn can_undo(&self) -> bool {
        !self.undo.is_empty()
    }

    pub fn can_redo(&self) -> bool {
        !self.redo.is_empty()
    }

    pub fn undo(&mut self, current: &Project) -> Option<Project> {
        Self::step(&mut self.undo, &mut self.redo, &mut self.last, current)
    }

    pub fn redo(&mut self, current: &Project) -> Option<Project> {
        Self::step(&mut self.redo, &mut self.undo, &mut self.last, current)
    }

    fn step(
        from: &mut Vec<Project>,
        to: &mut Vec<Project>,
        last: &mut Option<K>,
        current: &Project,
    ) -> Option<Project> {
        let mut project = from.pop()?;
        // How the pointer snaps and what to export are no edits, so they stay as they are.
        project.snap = current.snap;
        project.export = current.export;
        to.push(current.clone());
        *last = None;
        Some(project)
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Edge {
    Start,
    End,
    /// Held in the middle: everything selected moves.
    Whole,
}

/// What the pointer holds, and the time it was picked up at.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Grip {
    pub target: Selected,
    pub edge: Edge,
    pub at: u64,
}

pub struct Rules {
    /// How close an edge must come to snap. Zero turns snapping off.
    pub reach: u64,
    pub playhead: u64,
    /// The length of the music file.
    pub music_ns: u64,
}

/// The project as it would be if the pointer let go now.
#[derive(Debug, Clone, PartialEq)]
pub struct Draft {
    pub project: Project,
    pub selected: Vec<Selected>,
    /// For each part, which one it was before.
    pub order: Vec<usize>,
    /// How far the video is shown from its place, so that a dragged start stays at the pointer.
    pub shift: i64,
    /// Parts that are carried, and how far the pointer took them.
    pub carried: Vec<usize>,
    pub carry: i64,
    /// The time that something snapped to, or where carried parts would go in.
    pub guide: Option<u64>,
    /// The time of the source at a dragged edge.
    pub frame: Option<u64>,
}

impl Draft {
    fn new(project: &Project, selected: &[Selected]) -> Self {
        Self {
            project: project.clone(),
            selected: selected.to_vec(),
            order: (0..project.clips.len()).collect(),
            shift: 0,
            carried: Vec::new(),
            carry: 0,
            guide: None,
            frame: None,
        }
    }
}

/// Start and end of a title, a picture or the music.
pub fn span(project: &Project, target: Selected) -> Option<(u64, u64)> {
    match target {
        Selected::Overlay(index) => match project.creative.overlays.get(index)? {
            Overlay::Image(image) => Some((image.start_ns, image.end_ns)),
            Overlay::Text(text) => Some((text.start_ns, text.end_ns)),
        },
        Selected::Music => {
            let audio = project.creative.background_audio.as_ref()?;
            let length = audio.source_out_ns - audio.source_in_ns;
            Some((audio.position_ns, audio.position_ns + length))
        }
        Selected::Part(index) => {
            let clip = project.clips.get(index)?;
            Some((clip.position_ns, clip.end_ns()))
        }
        Selected::Sound(_) => None,
    }
}

/// What the project becomes when `grip` is dragged to `time`. Always worked out from the project
/// as it was before the drag, so going back and forth loses nothing.
pub fn drag(
    project: &Project,
    selected: &[Selected],
    grip: Grip,
    time: i64,
    rules: &Rules,
) -> Draft {
    let mut draft = Draft::new(project, selected);
    let moved = time - grip.at as i64;
    let done = match (grip.target, grip.edge) {
        (_, Edge::Whole) => carry(&mut draft, project, grip.target, moved, rules),
        (Selected::Part(index), edge) => trim(&mut draft, project, index, edge, moved, rules),
        (target, edge) => stretch(&mut draft, project, target, edge, moved, rules),
    };
    // A drag that would break the project does nothing.
    if done.is_none() || draft.project.validate().is_err() {
        return Draft::new(project, selected);
    }
    draft
}

/// Where a video of this length would go in if it were dropped at `at`: between two parts with
/// the magnet, else at the closest free place.
pub fn slot(project: &Project, length_ns: u64, at: u64) -> (usize, u64) {
    let parts = 0..project.clips.len();
    if project.magnet {
        let index = parts
            .take_while(|index| {
                let clip = &project.clips[*index];
                clip.position_ns + clip.length_ns() / 2 <= at
            })
            .count();
        let before = index.checked_sub(1).map(|before| &project.clips[before]);
        return (index, before.map_or(0, TimelineClip::end_ns));
    }
    let fixed: Vec<_> = parts.map(|index| bounds(project, index)).collect();
    let (start, end) = (at as i64, (at + length_ns) as i64);
    let start = start + nearest_free(&[(start, end)], &fixed, 0);
    let index = fixed.iter().take_while(|(from, _)| *from < start).count();
    (index, start as u64)
}

/// Put a whole video on the timeline. Without `extra` it is the opened clip once more.
pub fn insert(project: &mut Project, extra: Option<Extra>, at: u64) -> Result<usize, String> {
    if project.clips.len() >= MAX_TIMELINE_CLIPS {
        return Err("Timeline is at the 256 clip limit".into());
    }
    let length_ns = extra
        .as_ref()
        .map_or(project.duration_ns, |extra| extra.duration_ns);
    if length_ns < SHORTEST {
        return Err("A video part must be at least 0.1 seconds long".into());
    }
    let (index, position_ns) = slot(project, length_ns, at);
    let clip = TimelineClip {
        position_ns,
        source_in_ns: 0,
        source_out_ns: length_ns,
        extra,
    };
    project.clips.insert(index, clip);
    project.settle()?;
    Ok(index)
}

/// The correction that brings one of `edges` to the closest target within reach, and that target.
fn snap(edges: &[i64], targets: &[i64], reach: u64) -> Option<(i64, i64)> {
    if reach == 0 {
        return None;
    }
    edges
        .iter()
        .flat_map(|edge| targets.iter().map(move |target| (target - edge, *target)))
        .filter(|(correction, _)| correction.unsigned_abs() <= reach)
        .min_by_key(|(correction, _)| correction.unsigned_abs())
}

/// Times worth snapping to that stay where they are while `held` moves.
fn targets(project: &Project, held: &[Selected], cuts: bool, rules: &Rules) -> Vec<i64> {
    let items = (0..project.creative.overlays.len())
        .map(Selected::Overlay)
        .chain([Selected::Music]);
    let parts = (0..project.clips.len())
        .map(Selected::Part)
        .filter(|_| cuts);
    items
        .chain(parts)
        .filter(|item| !held.contains(item))
        .filter_map(|item| span(project, item))
        .flat_map(|(start, end)| [start, end])
        .chain([0, rules.playhead])
        .map(|time| time as i64)
        .collect()
}

fn trim(
    draft: &mut Draft,
    project: &Project,
    index: usize,
    edge: Edge,
    moved: i64,
    rules: &Rules,
) -> Option<()> {
    let clip = project.clips.get(index)?;
    let (start, end) = (clip.position_ns as i64, clip.end_ns() as i64);
    let shortest = SHORTEST.min(clip.end_ns() - clip.position_ns) as i64;
    let (before, after) = project.room(index);
    // Where the source begins and ends on the timeline.
    let first = start - clip.source_in_ns as i64;
    let last = first + project.source(clip).1 as i64;
    let held = [Selected::Part(index)];
    let mut times = targets(project, &held, !project.magnet, rules);
    let (edge_at, low, high) = if edge == Edge::Start {
        (start, first.max(before), end - shortest)
    } else {
        (end, start + shortest, last.min(after))
    };
    times.extend([low, high]);
    times.retain(|time| (low..=high).contains(time));
    let wanted = edge_at + moved;
    let snapped = snap(&[wanted], &times, rules.reach);
    let at = snapped
        .map_or(wanted, |(_, target)| target)
        .clamp(low, high);
    draft.guide = snapped.map(|_| at.max(0) as u64);
    let source = (at - first) as u64;
    let (from, to) = if edge == Edge::Start {
        draft.frame = Some(source);
        if project.magnet {
            draft.shift = at - start;
        }
        (source, clip.source_out_ns)
    } else {
        draft.frame = Some(source.saturating_sub(LAST_FRAME).max(clip.source_in_ns));
        (clip.source_in_ns, source)
    };
    draft.project.trim(index, from, to).ok()
}

fn stretch(
    draft: &mut Draft,
    project: &Project,
    target: Selected,
    edge: Edge,
    moved: i64,
    rules: &Rules,
) -> Option<()> {
    let (start, end) = span(project, target)?;
    let limit = project.timeline_duration_ns() as i64;
    let mut times = targets(project, &[target], true, rules);
    times.push(limit);
    let (start, end) = (start as i64, end as i64);
    let shortest = (SHORTEST as i64).min(end - start);
    let (wanted, low, high) = if edge == Edge::Start {
        (start + moved, 0, end - shortest)
    } else {
        (end + moved, start + shortest, limit.max(end))
    };
    times.retain(|time| (low..=high).contains(time));
    let snapped = snap(&[wanted], &times, rules.reach);
    let at = snapped
        .map_or(wanted, |(_, target)| target)
        .clamp(low, high);
    let (start, end) = if edge == Edge::Start {
        (at, end)
    } else {
        (start, at)
    };
    set_span(
        &mut draft.project,
        target,
        start as u64,
        end as u64,
        rules.music_ns,
    );
    // Music can run out of file before it reaches the pointer.
    let (start, end) = span(&draft.project, target)?;
    draft.guide = snapped
        .map(|_| at as u64)
        .filter(|at| [start, end].contains(at));
    Some(())
}

fn carry(
    draft: &mut Draft,
    project: &Project,
    lead: Selected,
    moved: i64,
    rules: &Rules,
) -> Option<()> {
    let held = draft.selected.clone();
    let mut parts: Vec<usize> = held
        .iter()
        .filter_map(|item| match item {
            Selected::Part(index) if *index < project.clips.len() => Some(*index),
            _ => None,
        })
        .collect();
    parts.sort_unstable();
    parts.dedup();
    // Things that move along with parts go as far as the part that is held.
    let (lead, lead_part) = match (lead, parts.first()) {
        (Selected::Part(index), _) => (lead, index),
        (_, Some(first)) => (Selected::Part(*first), *first),
        _ => (lead, 0),
    };
    let (lead_start, lead_end) = span(project, lead)?;
    let mut moved_by = moved;
    if parts.is_empty() || !project.magnet {
        let mut times = targets(project, &held, true, rules);
        if parts.is_empty() {
            times.push(project.timeline_duration_ns() as i64);
        }
        let edges = [lead_start as i64 + moved, lead_end as i64 + moved];
        if let Some((correction, target)) = snap(&edges, &times, rules.reach) {
            moved_by += correction;
            draft.guide = Some(target.max(0) as u64);
        }
    }
    if !parts.is_empty() {
        let block: u64 = parts
            .iter()
            .filter(|part| **part < lead_part)
            .map(|part| project.clips[*part].length_ns())
            .sum();
        let order = if project.magnet {
            let start = lead_start as i64 - block as i64 + moved;
            inserted(project, &parts, start)
        } else {
            let fixed: Vec<_> = (0..project.clips.len())
                .filter(|index| !parts.contains(index))
                .map(|index| bounds(project, index))
                .collect();
            let carried: Vec<_> = parts.iter().map(|index| bounds(project, *index)).collect();
            let free = nearest_free(&carried, &fixed, moved_by);
            if free != moved_by {
                moved_by = free;
                draft.guide = None;
            }
            for part in &parts {
                let clip = &mut draft.project.clips[*part];
                clip.position_ns = (clip.position_ns as i64 + moved_by) as u64;
            }
            let mut order: Vec<_> = (0..project.clips.len()).collect();
            order.sort_by_key(|index| draft.project.clips[*index].position_ns);
            order
        };
        draft.project.clips = order
            .iter()
            .map(|index| draft.project.clips[*index].clone())
            .collect();
        let place = |part: usize| order.iter().position(|index| *index == part).unwrap();
        draft.carried = parts.iter().map(|part| place(*part)).collect();
        draft.carry = moved;
        for item in &mut draft.selected {
            if let Selected::Part(index) = item
                && *index < order.len()
            {
                *index = place(*index);
            }
        }
        if project.magnet {
            draft.project.close_gaps();
            let start = draft.project.clips[place(lead_part)].position_ns;
            moved_by = start as i64 - lead_start as i64;
            if !order.is_sorted() {
                let first = draft.carried.iter().min()?;
                draft.guide = Some(draft.project.clips[*first].position_ns);
            }
        }
        draft.order = order;
    }
    let items: Vec<_> = held
        .iter()
        .filter(|item| matches!(item, Selected::Overlay(_) | Selected::Music))
        .filter_map(|item| Some((*item, span(project, *item)?)))
        .collect();
    if let (Some(first), Some(last)) = (
        items.iter().map(|(_, (start, _))| *start as i64).min(),
        items.iter().map(|(_, (_, end))| *end as i64).max(),
    ) {
        let limit = draft.project.timeline_duration_ns() as i64;
        let by = moved_by.min(limit - last).max(-first);
        if by != moved_by && parts.is_empty() {
            draft.guide = None;
        }
        for (item, (start, _)) in items {
            move_to(&mut draft.project, item, (start as i64 + by) as u64);
        }
    }
    let duration = draft.project.timeline_duration_ns();
    draft.project.creative.fit(duration);
    Some(())
}

fn bounds(project: &Project, index: usize) -> (i64, i64) {
    let clip = &project.clips[index];
    (clip.position_ns as i64, clip.end_ns() as i64)
}

/// The order of all parts when `parts` are put where a block starting at `start` belongs. It
/// passes a neighbour once it covers half of it, whichever side it comes from.
fn inserted(project: &Project, parts: &[usize], start: i64) -> Vec<usize> {
    let mut order: Vec<_> = (0..project.clips.len())
        .filter(|index| !parts.contains(index))
        .collect();
    let mut position = 0;
    let mut slot = 0;
    for index in &order {
        let length = project.clips[*index].length_ns() as i64;
        if start <= position + length / 2 {
            break;
        }
        position += length;
        slot += 1;
    }
    order.splice(slot..slot, parts.iter().copied());
    order
}

/// The distance closest to `wanted` at which no carried part overlaps another or starts before
/// zero. Both lists are in order and do not overlap by themselves.
fn nearest_free(carried: &[(i64, i64)], fixed: &[(i64, i64)], wanted: i64) -> i64 {
    let first = carried.first().map_or(0, |(start, _)| *start);
    let fits = |by: i64| {
        let mut others = fixed.iter().peekable();
        first + by >= 0
            && carried.iter().all(|(start, end)| {
                while others.next_if(|(_, last)| *last <= start + by).is_some() {}
                others.peek().is_none_or(|(next, _)| *next >= end + by)
            })
    };
    let mut choices: Vec<_> = carried
        .iter()
        .flat_map(|(start, end)| {
            fixed
                .iter()
                .flat_map(move |(from, to)| [from - end, to - start])
        })
        .chain([wanted, -first])
        .collect();
    choices.sort_by_key(|by| by.abs_diff(wanted));
    choices.into_iter().find(|by| fits(*by)).unwrap_or(0)
}

fn move_to(project: &mut Project, target: Selected, start: u64) {
    match target {
        Selected::Overlay(index) => {
            let (from, to) = match &mut project.creative.overlays[index] {
                Overlay::Image(image) => (&mut image.start_ns, &mut image.end_ns),
                Overlay::Text(text) => (&mut text.start_ns, &mut text.end_ns),
            };
            *to = start + *to - *from;
            *from = start;
        }
        Selected::Music => {
            if let Some(audio) = &mut project.creative.background_audio {
                audio.position_ns = start;
            }
        }
        _ => {}
    }
}

/// Show an overlay, or play music, from one time to another.
fn set_span(project: &mut Project, target: Selected, start: u64, end: u64, music_ns: u64) {
    match target {
        Selected::Overlay(index) => match project.creative.overlays.get_mut(index) {
            Some(Overlay::Image(image)) => (image.start_ns, image.end_ns) = (start, end),
            Some(Overlay::Text(title)) => (title.start_ns, title.end_ns) = (start, end),
            None => {}
        },
        Selected::Music => {
            if let Some(audio) = &mut project.creative.background_audio {
                cut_music(audio, start, end, music_ns);
            }
        }
        _ => {}
    }
}

/// Cut the start or end of music, without running past the file.
fn cut_music(audio: &mut BackgroundAudio, start: u64, end: u64, file_ns: u64) {
    // What is heard later stays where it is.
    let earliest = audio.position_ns.saturating_sub(audio.source_in_ns);
    let start = start.max(earliest);
    audio.source_in_ns = audio.source_in_ns + start - audio.position_ns;
    audio.position_ns = start;
    audio.source_out_ns = (audio.source_in_ns + end - start).min(file_ns.max(audio.source_out_ns));
    let length = audio.source_out_ns - audio.source_in_ns;
    audio.fade_in_ns = audio.fade_in_ns.min(length / 2);
    audio.fade_out_ns = audio.fade_out_ns.min(length / 2);
}

#[cfg(test)]
mod tests {
    use super::super::creative::{Creative, TextOverlay};
    use super::*;

    const S: u64 = 1_000_000_000;

    /// Parts of 4, 6 and 2 seconds from a source of 30, a title from 1 to 3 and music from 2 to 8.
    fn project() -> Project {
        let clip = |position, from, to| TimelineClip {
            position_ns: position * S,
            source_in_ns: from * S,
            source_out_ns: to * S,
            extra: None,
        };
        Project {
            version: 1,
            media: "clip.mp4".into(),
            duration_ns: 30 * S,
            clips: vec![clip(0, 5, 9), clip(4, 12, 18), clip(10, 20, 22)],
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
                background_audio: Some(BackgroundAudio {
                    path: "song.ogg".into(),
                    position_ns: 2 * S,
                    source_in_ns: S,
                    source_out_ns: 7 * S,
                    fade_in_ns: 2 * S,
                    fade_out_ns: 0,
                }),
            },
            framing: None,
            export: Default::default(),
        }
    }

    fn free() -> Project {
        Project {
            magnet: false,
            ..project()
        }
    }

    /// Thousands of edits in an order nobody would think of. Whatever happens, the project can be
    /// opened again, and every step can be undone and redone.
    #[test]
    fn random_edits_never_break_a_project_and_can_all_be_undone() {
        let mut state = 0x9e37_79b9_7f4a_7c15_u64;
        let mut random = move |below: u64| {
            state ^= state << 13;
            state ^= state >> 7;
            state ^= state << 17;
            state % below.max(1)
        };
        let (mut done, mut refused) = (0, 0);
        for round in 0..150 {
            let first = if round % 2 == 0 { project() } else { free() };
            let mut history = History::<()>::default();
            let mut steps = vec![first];
            for _ in 0..40 {
                let before = steps.last().unwrap();
                let mut after = before.clone();
                let part = random(before.clips.len() as u64 + 1) as usize;
                let time = random(before.timeline_duration_ns() + 2 * S);
                let what = random(9);
                let result = match what {
                    0 => after.split(part, time).map(drop),
                    1 => after.cut(part),
                    2 => after.reorder(part, time % 2 == 0).map(drop),
                    3 => after.trim(part, time, time + random(8 * S)),
                    4 => after.set_magnet(time % 2 == 0),
                    5 => {
                        let extra = (time % 3 > 0).then(|| Extra {
                            path: "other.mp4".into(),
                            duration_ns: random(12 * S),
                            sound: Some(1),
                        });
                        insert(&mut after, extra, time).map(drop)
                    }
                    _ => {
                        let target = match random(4) {
                            0 => Selected::Overlay(random(2) as usize),
                            1 => Selected::Music,
                            _ => Selected::Part(part),
                        };
                        let edge = [Edge::Start, Edge::End, Edge::Whole][random(3) as usize];
                        let mut selected = vec![target];
                        if random(3) == 0 {
                            selected.push(Selected::Part(random(4) as usize));
                        }
                        let rules = Rules {
                            reach: random(2) * S / 4,
                            playhead: random(20 * S),
                            music_ns: 9 * S,
                        };
                        let at = random(20 * S);
                        let grip = Grip { target, edge, at };
                        // Also far out of the window on both sides.
                        let to = random(120 * S) as i64 - 50 * S as i64;
                        after = drag(before, &selected, grip, to, &rules).project;
                        Ok(())
                    }
                };
                // An edit that fails is thrown away, like the interface does it.
                if result.is_err() {
                    refused += 1;
                    continue;
                }
                let valid = after.validate();
                assert_eq!(valid, Ok(()), "edit {what} broke {before:#?}\n{after:#?}");
                let saved = toml::to_string_pretty(&after).unwrap();
                assert_eq!(toml::from_str::<Project>(&saved).unwrap(), after);
                if after != *before {
                    history.remember(before.clone());
                    steps.push(after);
                    done += 1;
                }
            }
            let last = steps.last().unwrap().clone();
            let mut current = last.clone();
            for step in steps.iter().rev().skip(1) {
                current = history.undo(&current).unwrap();
                assert_eq!(current, *step);
            }
            assert!(!history.can_undo());
            while let Some(next) = history.redo(&current) {
                current = next;
            }
            assert_eq!(current, last);
        }
        assert!(
            done > 2000 && refused > 200,
            "{done} done, {refused} refused"
        );
    }

    const EXACT: Rules = Rules {
        reach: 0,
        playhead: 0,
        music_ns: 9 * S,
    };

    fn pull(project: &Project, target: Selected, edge: Edge, by: f64) -> Draft {
        pull_with(project, &[target], target, edge, by, &EXACT)
    }

    fn pull_with(
        project: &Project,
        selected: &[Selected],
        target: Selected,
        edge: Edge,
        by: f64,
        rules: &Rules,
    ) -> Draft {
        let grip = Grip {
            target,
            edge,
            at: 100 * S,
        };
        let time = 100 * S as i64 + (by * S as f64) as i64;
        drag(project, selected, grip, time, rules)
    }

    /// Position, start and end of each part in seconds.
    fn parts(project: &Project) -> Vec<(f64, f64, f64)> {
        let seconds = |ns: u64| ns as f64 / 1e9;
        project
            .clips
            .iter()
            .map(|clip| {
                (
                    seconds(clip.position_ns),
                    seconds(clip.source_in_ns),
                    seconds(clip.source_out_ns),
                )
            })
            .collect()
    }

    #[test]
    fn a_trimmed_end_takes_later_parts_along_and_comes_back() {
        let before = project();
        let shorter = pull(&before, Selected::Part(1), Edge::End, -2.0);
        assert_eq!(
            parts(&shorter.project),
            [(0.0, 5.0, 9.0), (4.0, 12.0, 16.0), (8.0, 20.0, 22.0)]
        );
        assert_eq!(shorter.frame, Some(16 * S - LAST_FRAME));
        // Restore it in a drag of its own, then once more past where it was.
        let restored = pull(&shorter.project, Selected::Part(1), Edge::End, 2.0);
        assert_eq!(parts(&restored.project), parts(&before));
        let longer = pull(&restored.project, Selected::Part(1), Edge::End, 3.0);
        assert_eq!(
            parts(&longer.project)[1..],
            [(4.0, 12.0, 21.0), (13.0, 20.0, 22.0)]
        );
        // The source ends at 30 and a tenth of a second always stays.
        let most = pull(&before, Selected::Part(1), Edge::End, 500.0);
        assert_eq!(parts(&most.project)[1], (4.0, 12.0, 30.0));
        let least = pull(&before, Selected::Part(1), Edge::End, -500.0);
        assert_eq!(least.project.clips[1].length_ns(), SHORTEST);
    }

    #[test]
    fn a_trimmed_start_stays_at_the_pointer_and_leaves_no_gap() {
        let before = project();
        let cut = pull(&before, Selected::Part(1), Edge::Start, 1.0);
        assert_eq!(
            parts(&cut.project),
            [(0.0, 5.0, 9.0), (4.0, 13.0, 18.0), (9.0, 20.0, 22.0)]
        );
        // It is drawn one second later until the pointer lets go.
        assert_eq!((cut.shift, cut.frame), (S as i64, Some(13 * S)));
        let back = pull(&cut.project, Selected::Part(1), Edge::Start, -1.0);
        assert_eq!(parts(&back.project), parts(&before));
        let all = pull(&before, Selected::Part(1), Edge::Start, -500.0);
        assert_eq!(parts(&all.project)[1], (4.0, 0.0, 18.0));
    }

    #[test]
    fn without_the_magnet_trimming_leaves_others_alone_and_stops_at_them() {
        let shorter = pull(&free(), Selected::Part(1), Edge::Start, 2.0);
        assert_eq!(
            parts(&shorter.project),
            [(0.0, 5.0, 9.0), (6.0, 14.0, 18.0), (10.0, 20.0, 22.0)]
        );
        assert_eq!(shorter.shift, 0);
        let blocked = pull(&shorter.project, Selected::Part(1), Edge::Start, -9.0);
        assert_eq!(parts(&blocked.project), parts(&free()));
        let blocked = pull(&free(), Selected::Part(1), Edge::End, 5.0);
        assert_eq!(parts(&blocked.project), parts(&free()));
    }

    #[test]
    fn a_carried_part_goes_in_where_it_covers_half_its_neighbour() {
        let before = project();
        let order = |by| pull(&before, Selected::Part(0), Edge::Whole, by).order;
        assert_eq!(order(2.9), [0, 1, 2]);
        assert_eq!(order(3.1), [1, 0, 2]);
        assert_eq!(order(500.0), [1, 2, 0]);
        let moved = pull(&before, Selected::Part(0), Edge::Whole, 3.1);
        assert_eq!(
            parts(&moved.project),
            [(0.0, 12.0, 18.0), (6.0, 5.0, 9.0), (10.0, 20.0, 22.0)]
        );
        assert_eq!(moved.selected, [Selected::Part(1)]);
        assert_eq!((moved.guide, &moved.carried[..]), (Some(6 * S), &[1][..]));
        // Back to its own place: nothing to undo.
        let still = pull(&before, Selected::Part(0), Edge::Whole, 1.0);
        assert_eq!((still.project, still.guide), (before, None));
    }

    #[test]
    fn several_selected_things_move_together() {
        let before = project();
        let selected = [Selected::Part(2), Selected::Part(0), Selected::Overlay(0)];
        // Parts 0 and 2 go behind part 1; the title follows the part that is held.
        let lead = Selected::Part(0);
        let moved = pull_with(&before, &selected, lead, Edge::Whole, 5.0, &EXACT);
        assert_eq!(moved.order, [1, 0, 2]);
        assert_eq!(
            span(&moved.project, Selected::Overlay(0)),
            Some((7 * S, 9 * S))
        );
        assert_eq!(moved.selected[..2], [Selected::Part(2), Selected::Part(1)]);
        // Titles and music keep their distance at both ends of the video.
        let both = [Selected::Overlay(0), Selected::Music];
        for (by, title, music) in [(50.0, 5, 6), (-50.0, 0, 1)] {
            let moved = pull_with(&before, &both, both[0], Edge::Whole, by, &EXACT);
            assert_eq!(span(&moved.project, both[0]).unwrap().0, title * S);
            assert_eq!(span(&moved.project, both[1]).unwrap().0, music * S);
        }
    }

    #[test]
    fn without_the_magnet_parts_stay_where_dropped_and_never_overlap() {
        // Far to the right leaves a gap, and the order follows.
        let moved = pull(&free(), Selected::Part(0), Edge::Whole, 20.0);
        assert_eq!(
            parts(&moved.project),
            [(4.0, 12.0, 18.0), (10.0, 20.0, 22.0), (20.0, 5.0, 9.0)]
        );
        // Dropped on others, it stops at the closest free place.
        let moved = pull(&free(), Selected::Part(0), Edge::Whole, 9.0);
        assert_eq!(moved.project.clips[2].position_ns, 12 * S);
        let moved = pull(&free(), Selected::Part(0), Edge::Whole, -3.0);
        assert_eq!(parts(&moved.project), parts(&free()));
        // Two parts with one between them move as they are, or not at all.
        let ends = [Selected::Part(0), Selected::Part(2)];
        let moved = pull_with(&free(), &ends, ends[0], Edge::Whole, 1.0, &EXACT);
        assert_eq!(parts(&moved.project), parts(&free()));
        for by in -40..60 {
            let moved = pull(&free(), Selected::Part(1), Edge::Whole, f64::from(by) / 2.0);
            let clips = &moved.project.clips;
            assert!(
                clips
                    .windows(2)
                    .all(|two| two[0].end_ns() <= two[1].position_ns),
                "{by}: {clips:?}"
            );
        }
    }

    #[test]
    fn edges_snap_within_reach_only() {
        let rules = Rules {
            reach: S / 5,
            playhead: 7 * S,
            music_ns: 9 * S,
        };
        let pulled = |project: &Project, target, edge, by| {
            pull_with(project, &[target], target, edge, by, &rules)
        };
        // The title's end meets the playhead, and its start a cut.
        let title = Selected::Overlay(0);
        let near = pulled(&project(), title, Edge::Whole, 3.9);
        assert_eq!(near.guide, Some(7 * S));
        assert_eq!(span(&near.project, title), Some((5 * S, 7 * S)));
        let far = pulled(&project(), title, Edge::Whole, 3.7);
        assert_eq!(far.guide, None);
        let cut = pulled(&project(), title, Edge::Start, -0.9);
        assert_eq!(span(&cut.project, title), Some((0, 3 * S)));
        // A part's end meets the playhead, and the end of its source.
        let part = pulled(&project(), Selected::Part(1), Edge::End, -2.9);
        assert_eq!(
            (part.guide, part.project.clips[1].end_ns()),
            (Some(7 * S), 7 * S)
        );
        let source = pulled(&project(), Selected::Part(1), Edge::End, 11.9);
        assert_eq!(source.project.clips[1].source_out_ns, 30 * S);
        let beside = pulled(&free(), Selected::Part(2), Edge::Whole, 5.1);
        assert_eq!(beside.guide, None);
        let joined = pulled(&beside.project, Selected::Part(2), Edge::Whole, -4.95);
        assert_eq!(joined.guide, Some(10 * S));
        assert_eq!(parts(&joined.project), parts(&free()));
    }

    #[test]
    fn another_video_goes_in_where_it_is_dropped() {
        let extra = Extra {
            path: "other.mp4".into(),
            duration_ns: 3 * S,
            sound: None,
        };
        // Parts of 4, 6 and 2 seconds: past the middle of the first means behind it.
        for (at, index) in [(0, 0), (S, 0), (3 * S, 1), (90 * S, 3)] {
            let mut project = project();
            assert_eq!(insert(&mut project, Some(extra.clone()), at), Ok(index));
            assert_eq!(project.timeline_duration_ns(), 15 * S);
            assert_eq!(project.extras(), [&extra]);
        }
        let mut project = free();
        project.clips.remove(1);
        insert(&mut project, Some(extra.clone()), 5 * S).unwrap();
        assert_eq!(project.clips[1].position_ns, 5 * S);
        insert(&mut project, Some(extra), 6 * S).unwrap();
        assert_eq!(
            project.clips[3].position_ns,
            12 * S,
            "no other gap is long enough"
        );
        // Its own length limits it, not that of the opened clip.
        let longest = pull(&project, Selected::Part(3), Edge::End, 50.0);
        assert_eq!(longest.project.clips[3].length_ns(), 3 * S);
        let shorter = pull(&project, Selected::Part(1), Edge::Start, 1.0);
        assert_eq!(shorter.project.clips[1].source_in_ns, S);
    }

    #[test]
    fn music_keeps_its_place_when_cut_and_never_runs_past_its_file() {
        let pulled = |edge, by| {
            let moved = pull(&project(), Selected::Music, edge, by).project;
            let audio = moved.creative.background_audio.unwrap();
            let seconds = |ns: u64| ns as f64 / 1e9;
            (
                seconds(audio.position_ns),
                seconds(audio.source_in_ns),
                seconds(audio.source_out_ns),
                seconds(audio.fade_in_ns),
            )
        };
        assert_eq!(pulled(Edge::Whole, 1.0), (3.0, 1.0, 7.0, 2.0));
        assert_eq!(pulled(Edge::Start, 3.0), (5.0, 4.0, 7.0, 1.5));
        assert_eq!(
            pulled(Edge::Start, -9.0),
            (1.0, 0.0, 7.0, 2.0),
            "one was hidden"
        );
        assert_eq!(
            pulled(Edge::End, 9.0),
            (2.0, 1.0, 9.0, 2.0),
            "the file ends at 9"
        );
    }

    #[test]
    fn each_gesture_is_one_step_and_snapping_is_none() {
        let mut history = History::default();
        let mut project = project();
        for (gesture, volume) in [(1, 90), (1, 80), (2, 70), (2, 60)] {
            history.remember_once(&project, gesture);
            project.master_volume = volume;
        }
        history.settle();
        history.remember_once(&project, 2);
        project.master_volume = 50;
        project.snap = false;
        let mut seen = Vec::new();
        while let Some(previous) = history.undo(&project) {
            seen.push(previous.master_volume);
            assert!(!previous.snap);
            project = previous;
        }
        assert_eq!(seen, [60, 80, 100]);
        project = history.redo(&project).unwrap();
        assert_eq!(project.master_volume, 80);
        history.remember(project.clone());
        assert!(!history.can_redo(), "a new edit replaces what was undone");
        for _ in 0..80 {
            history.remember(project.clone());
        }
        assert_eq!(history.undo.len(), HISTORY);
    }
}
