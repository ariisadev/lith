//! One line of text that ends with "…" where there is not room for all of it, which Iced's own
//! cannot.

use super::Message;
use iced::advanced::text::{self, Paragraph as _, Renderer as _};
use iced::advanced::widget::{Operation, Tree, tree};
use iced::advanced::{Layout, Widget, layout, mouse, renderer};
use iced::{Element, Font, Length, Pixels, Rectangle, Renderer, Size, Theme, alignment};
use unicode_segmentation::UnicodeSegmentation as _;

type Paragraph = <Renderer as text::Renderer>::Paragraph;

pub struct Line {
    content: String,
    size: f32,
    font: Font,
}

/// What was last shaped, so that text is only measured again when it or its room changes.
#[derive(Default)]
struct State {
    from: Option<(String, f32, f32, Font)>,
    shown: String,
    paragraph: Paragraph,
}

pub fn line<'a>(content: impl Into<String>, size: f32, font: Font) -> Element<'a, Message> {
    Element::new(Line {
        content: content.into(),
        size,
        font,
    })
}

impl Line {
    fn shape(&self, content: &str) -> Paragraph {
        Paragraph::with_text(text::Text {
            content,
            bounds: Size::INFINITE,
            size: Pixels(self.size),
            line_height: text::LineHeight::default(),
            font: self.font,
            align_x: text::Alignment::Default,
            align_y: alignment::Vertical::Top,
            shaping: text::Shaping::default(),
            wrapping: text::Wrapping::None,
        })
    }

    /// The text, or as much of its start as fits together with "…".
    fn fit(&self, room: f32) -> (String, Paragraph) {
        let whole = self.shape(&self.content);
        if whole.min_width() <= room {
            return (self.content.clone(), whole);
        }
        // A letter with its accents, or an emoji of several parts, stays whole.
        let ends: Vec<_> = self
            .content
            .grapheme_indices(true)
            .map(|(at, _)| at)
            .collect();
        let cut = |end: usize| format!("{}…", self.content[..end].trim_end());
        // The longest start that fits lies before the first one that does not.
        let fits = ends.partition_point(|end| self.shape(&cut(*end)).min_width() <= room);
        let shown = cut(ends[fits.saturating_sub(1)]);
        let paragraph = self.shape(&shown);
        (shown, paragraph)
    }
}

impl Widget<Message, Theme, Renderer> for Line {
    fn tag(&self) -> tree::Tag {
        tree::Tag::of::<State>()
    }

    fn state(&self) -> tree::State {
        tree::State::new(State::default())
    }

    fn size(&self) -> Size<Length> {
        Size::new(Length::Shrink, Length::Shrink)
    }

    fn layout(&mut self, tree: &mut Tree, _: &Renderer, limits: &layout::Limits) -> layout::Node {
        let state = tree.state.downcast_mut::<State>();
        let from = (
            self.content.clone(),
            limits.max().width,
            self.size,
            self.font,
        );
        if state.from.as_ref() != Some(&from) {
            (state.shown, state.paragraph) = self.fit(from.1);
            state.from = Some(from);
        }
        let size = state.paragraph.min_bounds();
        layout::Node::new(limits.resolve(Length::Shrink, Length::Shrink, size))
    }

    fn operate(
        &mut self,
        tree: &mut Tree,
        layout: Layout<'_>,
        _: &Renderer,
        operation: &mut dyn Operation,
    ) {
        let state = tree.state.downcast_ref::<State>();
        operation.text(None, layout.bounds(), &state.shown);
    }

    fn draw(
        &self,
        tree: &Tree,
        renderer: &mut Renderer,
        _: &Theme,
        style: &renderer::Style,
        layout: Layout<'_>,
        _: mouse::Cursor,
        viewport: &Rectangle,
    ) {
        let bounds = layout.bounds();
        if let Some(clip) = bounds.intersection(viewport) {
            let state = tree.state.downcast_ref::<State>();
            renderer.fill_paragraph(&state.paragraph, bounds.position(), style.text_color, clip);
        }
    }
}
