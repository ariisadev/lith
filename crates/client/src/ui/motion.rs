//! Movement: a spring that never overshoots, and widgets that own one. Each asks for its next
//! frame only while it moves, so a window at rest draws nothing.

use super::{Message, style};
use iced::advanced::layout::{self, Layout};
use iced::advanced::widget::{Operation, Tree, tree};
use iced::advanced::{Clipboard, Renderer as _, Shell, Widget, overlay, renderer};
use iced::widget::canvas::{self, Event as CanvasEvent, Frame, Geometry, Path};
use iced::{
    Color, Element, Event, Length, Point, Rectangle, Renderer, Size, Theme, Vector, mouse, window,
};
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::Instant;

/// Response of small things such as a button under the pointer: settled in about 140 ms.
pub const QUICK: f32 = 42.0;
/// Response of things that travel, such as panels: settled in about 240 ms.
pub const SMOOTH: f32 = 25.0;

/// Whether everything takes its final place at once, by Lith's own setting.
static STILL: AtomicBool = AtomicBool::new(false);
/// The same, by the system's setting.
static SYSTEM_STILL: AtomicBool = AtomicBool::new(false);

pub fn set_still(still: bool) {
    STILL.store(still, Ordering::Relaxed);
}

pub fn set_system_still(still: bool) {
    SYSTEM_STILL.store(still, Ordering::Relaxed);
}

fn still() -> bool {
    STILL.load(Ordering::Relaxed) || SYSTEM_STILL.load(Ordering::Relaxed)
}

/// A critically damped spring: it can be sent elsewhere at any time and keeps its speed.
#[derive(Debug, Clone, Copy, Default)]
pub struct Glide {
    pub value: f32,
    velocity: f32,
    at: Option<Instant>,
}

impl Glide {
    pub fn new(value: f32) -> Self {
        Self {
            value,
            ..Self::default()
        }
    }

    /// Move towards `target` until `now`. Returns whether it needs another frame.
    pub fn toward(&mut self, target: f32, response: f32, now: Instant) -> bool {
        let offset = self.value - target;
        // Close enough that no pixel or shade would change any more.
        if still() || offset.abs() < 0.002 && self.velocity.abs() < 0.05 {
            *self = Self::new(target);
            return false;
        }
        let time = self
            .at
            .replace(now)
            .map_or(0.0, |at| now.saturating_duration_since(at).as_secs_f32());
        let drift = self.velocity + response * offset;
        let decay = (-response * time).exp();
        self.value = target + (offset + drift * time) * decay;
        self.velocity = (drift - response * (offset + drift * time)) * decay;
        true
    }
}

pub fn mix(from: Color, to: Color, amount: f32) -> Color {
    let part = |from: f32, to: f32| from + (to - from) * amount.clamp(0.0, 1.0);
    Color {
        r: part(from.r, to.r),
        g: part(from.g, to.g),
        b: part(from.b, to.b),
        a: part(from.a, to.a),
    }
}

/// Content that travels into place when it appears or when its `key` changes, and out again when
/// it is no longer `shown`. Only the picture moves; the layout stays as it is.
pub struct Slide<'a> {
    content: Element<'a, Message>,
    from: Vector,
    key: u64,
    shown: bool,
    /// Whether a new key turns the way around where the content is, instead of starting anew.
    turns: bool,
}

struct SlideState {
    key: u64,
    away: Glide,
}

pub fn slide<'a>(
    content: impl Into<Element<'a, Message>>,
    from: Vector,
    key: u64,
    shown: bool,
) -> Element<'a, Message> {
    Element::new(Slide {
        content: content.into(),
        from,
        key,
        shown,
        turns: false,
    })
}

/// Content whose layout just moved by `-shift` glides there from where it was. The opposite
/// shift turns it around, and none leaves it at rest.
pub fn shifted<'a>(content: impl Into<Element<'a, Message>>, shift: f32) -> Element<'a, Message> {
    Element::new(Slide {
        content: content.into(),
        from: Vector::new(shift, 0.0),
        key: shift.to_bits().into(),
        shown: true,
        turns: true,
    })
}

impl Widget<Message, Theme, Renderer> for Slide<'_> {
    fn tag(&self) -> tree::Tag {
        tree::Tag::of::<SlideState>()
    }

    fn state(&self) -> tree::State {
        tree::State::new(SlideState {
            key: self.key,
            away: Glide::new(if self.from == Vector::ZERO { 0.0 } else { 1.0 }),
        })
    }

    fn children(&self) -> Vec<Tree> {
        vec![Tree::new(&self.content)]
    }

    fn diff(&self, tree: &mut Tree) {
        let state = tree.state.downcast_mut::<SlideState>();
        if state.key != self.key {
            state.key = self.key;
            state.away = Glide::new(if self.turns {
                1.0 - state.away.value
            } else {
                1.0
            });
        }
        tree.diff_children(std::slice::from_ref(&self.content));
    }

    fn size(&self) -> Size<Length> {
        self.content.as_widget().size()
    }

    fn size_hint(&self) -> Size<Length> {
        self.content.as_widget().size_hint()
    }

    fn layout(
        &mut self,
        tree: &mut Tree,
        renderer: &Renderer,
        limits: &layout::Limits,
    ) -> layout::Node {
        self.content
            .as_widget_mut()
            .layout(&mut tree.children[0], renderer, limits)
    }

    fn operate(
        &mut self,
        tree: &mut Tree,
        layout: Layout<'_>,
        renderer: &Renderer,
        operation: &mut dyn Operation,
    ) {
        self.content
            .as_widget_mut()
            .operate(&mut tree.children[0], layout, renderer, operation);
    }

    fn update(
        &mut self,
        tree: &mut Tree,
        event: &Event,
        layout: Layout<'_>,
        cursor: mouse::Cursor,
        renderer: &Renderer,
        clipboard: &mut dyn Clipboard,
        shell: &mut Shell<'_, Message>,
        viewport: &Rectangle,
    ) {
        if let Event::Window(window::Event::RedrawRequested(now)) = event {
            let state = tree.state.downcast_mut::<SlideState>();
            let target = if self.shown { 0.0 } else { 1.0 };
            if state.away.toward(target, SMOOTH, *now) {
                shell.request_redraw();
            }
        }
        self.content.as_widget_mut().update(
            &mut tree.children[0],
            event,
            layout,
            cursor,
            renderer,
            clipboard,
            shell,
            viewport,
        );
    }

    fn draw(
        &self,
        tree: &Tree,
        renderer: &mut Renderer,
        theme: &Theme,
        style: &renderer::Style,
        layout: Layout<'_>,
        cursor: mouse::Cursor,
        viewport: &Rectangle,
    ) {
        let away = tree.state.downcast_ref::<SlideState>().away.value;
        let draw = |renderer: &mut Renderer, viewport: &Rectangle| {
            self.content.as_widget().draw(
                &tree.children[0],
                renderer,
                theme,
                style,
                layout,
                cursor,
                viewport,
            );
        };
        if away == 0.0 {
            draw(renderer, viewport);
        } else {
            let shift = self.from * away;
            // What is about to come into view is drawn as well. A layer of its own covers what it
            // passes over, including text.
            let seen = *viewport - shift;
            renderer.with_layer(*viewport, |renderer| {
                renderer.with_translation(shift, |renderer| draw(renderer, &seen));
            });
        }
    }

    fn mouse_interaction(
        &self,
        tree: &Tree,
        layout: Layout<'_>,
        cursor: mouse::Cursor,
        viewport: &Rectangle,
        renderer: &Renderer,
    ) -> mouse::Interaction {
        self.content.as_widget().mouse_interaction(
            &tree.children[0],
            layout,
            cursor,
            viewport,
            renderer,
        )
    }

    fn overlay<'b>(
        &'b mut self,
        tree: &'b mut Tree,
        layout: Layout<'b>,
        renderer: &Renderer,
        viewport: &Rectangle,
        translation: Vector,
    ) -> Option<overlay::Element<'b, Message, Theme, Renderer>> {
        self.content.as_widget_mut().overlay(
            &mut tree.children[0],
            layout,
            renderer,
            viewport,
            translation,
        )
    }
}

fn pill(frame: &mut Frame, area: Rectangle, color: Color) {
    let radius = area.width.min(area.height) / 2.0;
    let shape = Path::rounded_rectangle(area.position(), area.size(), radius.into());
    frame.fill(&shape, color);
}

/// A pill behind one of several equal places in a row. It slides when another one is chosen.
pub struct Marker {
    /// Offset of the marked place from the left.
    pub at: f32,
    /// Size of one place.
    pub size: Size,
    pub color: fn(&Theme) -> Color,
}

/// No position is known until the first frame, where it starts in place.
#[derive(Default)]
pub struct MarkerState(Option<Glide>);

impl<M> canvas::Program<M> for Marker {
    type State = MarkerState;

    fn update(
        &self,
        state: &mut MarkerState,
        event: &CanvasEvent,
        _: Rectangle,
        _: mouse::Cursor,
    ) -> Option<canvas::Action<M>> {
        let CanvasEvent::Window(window::Event::RedrawRequested(now)) = event else {
            return None;
        };
        let glide = state.0.get_or_insert(Glide::new(self.at));
        glide
            .toward(self.at, SMOOTH, *now)
            .then(canvas::Action::request_redraw)
    }

    fn draw(
        &self,
        state: &MarkerState,
        renderer: &Renderer,
        theme: &Theme,
        bounds: Rectangle,
        _: mouse::Cursor,
    ) -> Vec<Geometry> {
        let mut frame = Frame::new(renderer, bounds.size());
        let at = state.0.map_or(self.at, |glide| glide.value);
        pill(
            &mut frame,
            Rectangle::new(Point::new(at, 0.0), self.size),
            (self.color)(theme),
        );
        vec![frame.into_geometry()]
    }
}

/// A pill that slides over a list of equal places, like [`Marker`], and shows `content` where it
/// is: the same list in the colours that are readable on it. So no label changes its colour before
/// the pill is there or after it has left.
pub struct Highlight<'a> {
    pub(super) content: Element<'a, Message>,
    /// Offset of the marked place from the top.
    pub at: f32,
    pub size: Size,
    pub color: fn(&Theme) -> Color,
    pub text_color: fn(&Theme) -> Color,
}

impl Highlight<'_> {
    fn area(&self, tree: &Tree, bounds: Rectangle) -> Rectangle {
        let at = tree.state.downcast_ref::<MarkerState>().0;
        let at = at.map_or(self.at, |glide| glide.value);
        Rectangle::new(bounds.position() + Vector::new(0.0, at), self.size)
    }
}

impl Widget<Message, Theme, Renderer> for Highlight<'_> {
    fn tag(&self) -> tree::Tag {
        tree::Tag::of::<MarkerState>()
    }

    fn state(&self) -> tree::State {
        tree::State::new(MarkerState::default())
    }

    fn children(&self) -> Vec<Tree> {
        vec![Tree::new(&self.content)]
    }

    fn diff(&self, tree: &mut Tree) {
        tree.diff_children(std::slice::from_ref(&self.content));
    }

    fn size(&self) -> Size<Length> {
        self.content.as_widget().size()
    }

    fn layout(
        &mut self,
        tree: &mut Tree,
        renderer: &Renderer,
        limits: &layout::Limits,
    ) -> layout::Node {
        self.content
            .as_widget_mut()
            .layout(&mut tree.children[0], renderer, limits)
    }

    fn update(
        &mut self,
        tree: &mut Tree,
        event: &Event,
        _: Layout<'_>,
        _: mouse::Cursor,
        _: &Renderer,
        _: &mut dyn Clipboard,
        shell: &mut Shell<'_, Message>,
        _: &Rectangle,
    ) {
        if let Event::Window(window::Event::RedrawRequested(now)) = event {
            let state = tree.state.downcast_mut::<MarkerState>();
            let glide = state.0.get_or_insert(Glide::new(self.at));
            if glide.toward(self.at, SMOOTH, *now) {
                shell.request_redraw();
            }
        }
    }

    fn draw(
        &self,
        tree: &Tree,
        renderer: &mut Renderer,
        theme: &Theme,
        _: &renderer::Style,
        layout: Layout<'_>,
        cursor: mouse::Cursor,
        _: &Rectangle,
    ) {
        let style = renderer::Style {
            text_color: (self.text_color)(theme),
        };
        let area = self.area(tree, layout.bounds());
        renderer.with_layer(area, |renderer| {
            renderer.fill_quad(
                renderer::Quad {
                    bounds: area,
                    border: iced::border::rounded(area.width.min(area.height) / 2.0),
                    ..renderer::Quad::default()
                },
                (self.color)(theme),
            );
            self.content.as_widget().draw(
                &tree.children[0],
                renderer,
                theme,
                &style,
                layout,
                cursor,
                &area,
            );
        });
    }
}

impl<'a> From<Highlight<'a>> for Element<'a, Message> {
    fn from(highlight: Highlight<'a>) -> Self {
        Element::new(highlight)
    }
}

/// How far something is, as a thin line that glides to each new value.
pub struct Progress {
    /// From 0 to 1.
    pub part: f32,
}

impl<M> canvas::Program<M> for Progress {
    type State = Glide;

    fn update(
        &self,
        shown: &mut Glide,
        event: &CanvasEvent,
        _: Rectangle,
        _: mouse::Cursor,
    ) -> Option<canvas::Action<M>> {
        let CanvasEvent::Window(window::Event::RedrawRequested(now)) = event else {
            return None;
        };
        shown
            .toward(self.part, SMOOTH / 2.0, *now)
            .then(canvas::Action::request_redraw)
    }

    fn draw(
        &self,
        shown: &Glide,
        renderer: &Renderer,
        theme: &Theme,
        bounds: Rectangle,
        _: mouse::Cursor,
    ) -> Vec<Geometry> {
        let mut frame = Frame::new(renderer, bounds.size());
        let track = Rectangle::with_size(bounds.size());
        pill(
            &mut frame,
            track,
            theme.extended_palette().background.stronger.color,
        );
        let width = bounds.width * shown.value.clamp(0.0, 1.0);
        if width >= 1.0 {
            let done = Rectangle {
                width: width.max(bounds.height),
                ..track
            };
            pill(&mut frame, done, style::accent(theme));
        }
        vec![frame.into_geometry()]
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::time::Duration;

    #[test]
    fn springs_settle_in_time_without_overshooting_at_any_frame_rate() {
        for (response, limit) in [(QUICK, 180), (SMOOTH, 300)] {
            for frame in [4, 7, 16, 33] {
                let mut glide = Glide::default();
                let start = Instant::now();
                let mut time = 0;
                glide.toward(1.0, response, start);
                while (glide.value - 1.0).abs() > 0.01 {
                    time += frame;
                    glide.toward(1.0, response, start + Duration::from_millis(time));
                    assert!(glide.value <= 1.0 + 1e-5, "overshot");
                    assert!(time <= limit, "{response} took over {limit} ms");
                }
            }
        }
    }

    #[test]
    fn a_shift_starts_where_the_content_was_and_turns_around_there() {
        let place = |tree: &Tree, layout: f32, shift: f32| {
            layout + shift * tree.state.downcast_ref::<SlideState>().away.value
        };
        let content = |shift| shifted(iced::widget::space(), shift);
        let mut tree = Tree::new(content(0.0));
        assert_eq!(place(&tree, 212.0, 0.0), 212.0);
        tree.state.downcast_mut::<SlideState>().away = Glide::new(0.0);
        // The layout jumps from 212 to 76, the picture does not.
        tree.diff(content(136.0));
        assert_eq!(place(&tree, 76.0, 136.0), 212.0);
        // Back again while it is a quarter of the way from its goal.
        tree.state.downcast_mut::<SlideState>().away = Glide::new(0.25);
        tree.diff(content(-136.0));
        assert_eq!(place(&tree, 212.0, -136.0), 76.0 + 34.0);
    }

    #[test]
    fn an_interrupted_spring_turns_around_without_a_jump_and_then_rests() {
        let start = Instant::now();
        let at = |ms| start + Duration::from_millis(ms);
        let mut glide = Glide::default();
        for ms in (0..=48).step_by(8) {
            glide.toward(1.0, SMOOTH, at(ms));
        }
        let before = glide;
        assert!(before.velocity > 0.0);
        glide.toward(0.0, SMOOTH, at(49));
        // It still moves the old way for a moment, as something with weight does.
        assert!(glide.value >= before.value);
        assert!(glide.value - before.value < 0.02);
        let mut ms = 49;
        while glide.toward(0.0, SMOOTH, at(ms)) {
            ms += 8;
            assert!(ms < 1000, "never rests");
        }
        assert_eq!(glide.value, 0.0);
    }
}
