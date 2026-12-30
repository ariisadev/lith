//! Lays a view out without a window, so tests can measure it, move the focus and press keys.
// Each test uses a part of this.
#![allow(dead_code)]

use super::{Message, style};
use iced::advanced::renderer::Headless;
use iced::advanced::widget::operation::{self, Focusable, Outcome, Scrollable};
use iced::advanced::widget::{Id, Operation, Tree};
use iced::advanced::{Layout, Shell, clipboard, layout, mouse};
use iced::keyboard::{self, Key, key::Named};
use iced::{Element, Event, Rectangle, Renderer, Size, Vector};

pub struct Screen<'a> {
    element: Element<'a, Message>,
    tree: Tree,
    node: layout::Node,
    renderer: Renderer,
    size: Size,
}

/// What is on the screen, placed where it is seen after scrolling.
#[derive(Default)]
pub struct Seen {
    /// Every control that can have the focus, and whether it has it.
    pub controls: Vec<(Rectangle, bool)>,
    /// The focused control, and whether the scroll areas around it show all of it.
    pub focused: Option<(Rectangle, bool)>,
    pub texts: Vec<(String, Rectangle)>,
    /// Scroll areas: their place and the size of what they hold.
    pub scrolls: Vec<(Rectangle, Size)>,
    inside: Vec<(Rectangle, Vector)>,
    next: Option<(Rectangle, Vector)>,
}

impl Seen {
    fn place(&self, bounds: Rectangle) -> Rectangle {
        self.inside
            .iter()
            .fold(bounds, |bounds, (_, by)| bounds - *by)
    }

    pub fn text(&self, text: &str) -> Rectangle {
        self.texts
            .iter()
            .find(|(found, _)| found == text)
            .unwrap_or_else(|| panic!("no text {text:?}"))
            .1
    }
}

impl Operation for Seen {
    fn traverse(&mut self, operate: &mut dyn FnMut(&mut dyn Operation)) {
        let area = self.next.take();
        self.inside.extend(area);
        operate(self);
        if area.is_some() {
            self.inside.pop();
        }
    }

    fn scrollable(
        &mut self,
        _: Option<&Id>,
        bounds: Rectangle,
        content: Rectangle,
        translation: Vector,
        _: &mut dyn Scrollable,
    ) {
        let shown = self.place(bounds);
        self.scrolls.push((shown, content.size()));
        self.next = Some((shown, translation));
    }

    fn focusable(&mut self, _: Option<&Id>, bounds: Rectangle, state: &mut dyn Focusable) {
        let shown = self.place(bounds);
        self.controls.push((shown, state.is_focused()));
        if state.is_focused() {
            let visible = self.inside.iter().all(|(area, _)| {
                shown.x >= area.x - 0.5
                    && shown.y >= area.y - 0.5
                    && shown.x + shown.width <= area.x + area.width + 0.5
                    && shown.y + shown.height <= area.y + area.height + 0.5
            });
            self.focused = Some((shown, visible));
        }
    }

    fn text(&mut self, _: Option<&Id>, bounds: Rectangle, text: &str) {
        let shown = self.place(bounds);
        self.texts.push((text.to_owned(), shown));
    }
}

impl<'a> Screen<'a> {
    pub fn new(element: impl Into<Element<'a, Message>>, width: f32, height: f32) -> Self {
        Self::resume(element, width, height, Tree::empty())
    }

    /// What the widgets remember, to show the next view with, as the runtime does.
    pub fn into_tree(self) -> Tree {
        self.tree
    }

    pub fn resume(
        element: impl Into<Element<'a, Message>>,
        width: f32,
        height: f32,
        mut tree: Tree,
    ) -> Self {
        static FONTS: std::sync::Once = std::sync::Once::new();
        FONTS.call_once(|| {
            let mut fonts = iced::advanced::graphics::text::font_system()
                .write()
                .unwrap();
            for file in style::FONT_FILES {
                fonts.load_font(file.into());
            }
        });
        let renderer = tokio::runtime::Builder::new_current_thread()
            .build()
            .unwrap()
            .block_on(<Renderer as Headless>::new(
                style::FONT,
                style::BODY.into(),
                Some("tiny-skia"),
            ))
            .expect("headless renderer");
        let mut element = element.into();
        let size = Size::new(width, height);
        tree.diff(element.as_widget());
        let node = element.as_widget_mut().layout(
            &mut tree,
            &renderer,
            &layout::Limits::new(Size::ZERO, size),
        );
        Self {
            element,
            tree,
            node,
            renderer,
            size,
        }
    }

    /// Run an operation, and whatever it chains, as the runtime would.
    pub fn operate<T: 'static>(&mut self, mut operation: Box<dyn Operation<T>>) -> Option<T> {
        loop {
            self.element.as_widget_mut().operate(
                &mut self.tree,
                Layout::new(&self.node),
                &self.renderer,
                &mut operation::black_box(&mut operation),
            );
            match operation.finish() {
                Outcome::Chain(next) => operation = next,
                Outcome::Some(value) => return Some(value),
                Outcome::None => return None,
            }
        }
    }

    pub fn seen(&mut self) -> Seen {
        let mut seen = Seen::default();
        self.element.as_widget_mut().operate(
            &mut self.tree,
            Layout::new(&self.node),
            &self.renderer,
            &mut seen,
        );
        seen
    }

    /// Let the widgets see a new frame, and return what they report.
    pub fn redraw(&mut self) -> Vec<Message> {
        let now = std::time::Instant::now();
        self.send(&Event::Window(iced::window::Event::RedrawRequested(now)))
            .0
    }

    /// Press a key, and return the messages and whether a widget kept the key to itself.
    pub fn press(&mut self, key: Named) -> (Vec<Message>, bool) {
        let event = Event::Keyboard(keyboard::Event::KeyPressed {
            key: Key::Named(key),
            modified_key: Key::Named(key),
            physical_key: keyboard::key::Physical::Unidentified(
                keyboard::key::NativeCode::Unidentified,
            ),
            location: keyboard::Location::Standard,
            modifiers: keyboard::Modifiers::default(),
            text: None,
            repeat: false,
        });
        self.send(&event)
    }

    fn send(&mut self, event: &Event) -> (Vec<Message>, bool) {
        let mut messages = Vec::new();
        let mut shell = Shell::new(&mut messages);
        self.element.as_widget_mut().update(
            &mut self.tree,
            event,
            Layout::new(&self.node),
            mouse::Cursor::Unavailable,
            &self.renderer,
            &mut clipboard::Null,
            &mut shell,
            &Rectangle::with_size(self.size),
        );
        let captured = shell.is_event_captured();
        (messages, captured)
    }
}
