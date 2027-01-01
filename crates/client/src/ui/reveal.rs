//! Scrolls the control that has the keyboard focus into view, which Iced's focus moves do not.

use iced::advanced::widget::operation::{Focusable, Outcome, Scrollable};
use iced::advanced::widget::{Id, Operation};
use iced::widget::scrollable::AbsoluteOffset;
use iced::{Rectangle, Vector};

/// Room left around the control, enough for its focus ring.
pub const EDGE: f32 = 8.0;

#[derive(Clone, Copy)]
struct Area {
    index: usize,
    bounds: Rectangle,
    translation: Vector,
    bottom: f32,
}

/// The first pass: find the focused control and how far each scroll area around it has to move.
struct Find {
    /// How much of the page's lower edge the floating bars cover, with the usual margin.
    covered: f32,
    areas: usize,
    next: Option<Area>,
    inside: Vec<Area>,
    moves: Vec<(usize, Vector)>,
}

/// The second pass: move them. Areas are told apart by their order, so they need no names.
struct Move {
    areas: usize,
    moves: Vec<(usize, Vector)>,
}

pub fn focused<T: 'static>(covered: f32) -> impl Operation<T> {
    Find {
        covered,
        areas: 0,
        next: None,
        inside: Vec::new(),
        moves: Vec::new(),
    }
}

/// How far to scroll so that a span is visible. One that does not fit shows its start.
fn shift(start: f32, length: f32, from: f32, size: f32, after: f32) -> f32 {
    let under = start - from - EDGE;
    let over = start + length - (from + size - after);
    if under < 0.0 {
        under
    } else {
        over.clamp(0.0, under)
    }
}

impl<T: 'static> Operation<T> for Find {
    fn traverse(&mut self, operate: &mut dyn FnMut(&mut dyn Operation<T>)) {
        // A scroll area asks for its content right after it has described itself.
        let area = self.next.take();
        self.inside.extend(area);
        operate(self);
        if area.is_some() {
            self.inside.pop();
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
        let page = id == Some(&Id::new("page"));
        self.next = Some(Area {
            index: self.areas,
            bounds,
            translation,
            bottom: if page { self.covered } else { EDGE },
        });
        self.areas += 1;
    }

    fn focusable(&mut self, _: Option<&Id>, bounds: Rectangle, state: &mut dyn Focusable) {
        if !state.is_focused() {
            return;
        }
        let mut target = bounds;
        for area in self.inside.iter().rev() {
            let shown = target - area.translation;
            let view = area.bounds;
            let by = Vector::new(
                shift(shown.x, shown.width, view.x, view.width, EDGE),
                shift(shown.y, shown.height, view.y, view.height, area.bottom),
            );
            self.moves.push((area.index, by));
            target = shown - by;
        }
    }

    fn finish(&self) -> Outcome<T> {
        Outcome::Chain(Box::new(Move {
            areas: 0,
            moves: self.moves.clone(),
        }))
    }
}

impl<T> Operation<T> for Move {
    fn traverse(&mut self, operate: &mut dyn FnMut(&mut dyn Operation<T>)) {
        operate(self);
    }

    fn scrollable(
        &mut self,
        _: Option<&Id>,
        bounds: Rectangle,
        content: Rectangle,
        _: Vector,
        state: &mut dyn Scrollable,
    ) {
        if let Some((_, by)) = self.moves.iter().find(|(index, _)| *index == self.areas)
            && *by != Vector::ZERO
        {
            state.scroll_by(AbsoluteOffset { x: by.x, y: by.y }, bounds, content);
        }
        self.areas += 1;
    }
}
