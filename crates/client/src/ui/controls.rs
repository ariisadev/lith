//! Buttons and switches that answer the pointer smoothly and can be used from the keyboard, which
//! Iced's own cannot.

use super::motion::{Glide, QUICK, mix};
use super::{Message, style};
use iced::advanced::layout::{self, Layout};
use iced::advanced::widget::operation::Focusable;
use iced::advanced::widget::{Operation, Tree, tree};
use iced::advanced::{Clipboard, Renderer as _, Shell, Widget, overlay, renderer};
use iced::keyboard::{self, Key, key::Named};
use iced::widget::button::{Status, Style};
use iced::{
    Background, Border, Color, Element, Event, Length, Padding, Rectangle, Renderer, Shadow, Size,
    Theme, Vector, border, mouse, touch, window,
};

/// What a control remembers between frames.
#[derive(Default)]
struct Touch {
    pressed: bool,
    focused: bool,
    hover: Glide,
    press: Glide,
    on: Option<Glide>,
}

impl Focusable for Touch {
    fn is_focused(&self) -> bool {
        self.focused
    }
    fn focus(&mut self) {
        self.focused = true;
    }
    fn unfocus(&mut self) {
        self.focused = false;
    }
}

impl Touch {
    /// Whether an event activates the control, by pointer or by key.
    fn activated(&mut self, event: &Event, over: bool, shell: &mut Shell<'_, Message>) -> bool {
        match event {
            Event::Mouse(mouse::Event::ButtonPressed(mouse::Button::Left))
            | Event::Touch(touch::Event::FingerPressed { .. }) => {
                // The focus outline is for the keyboard.
                self.focused = false;
                if over {
                    self.pressed = true;
                    shell.capture_event();
                    shell.request_redraw();
                }
            }
            Event::Mouse(mouse::Event::ButtonReleased(mouse::Button::Left))
            | Event::Touch(touch::Event::FingerLifted { .. }) => {
                if std::mem::take(&mut self.pressed) {
                    shell.capture_event();
                    shell.request_redraw();
                    return over;
                }
            }
            Event::Touch(touch::Event::FingerLost { .. }) => self.pressed = false,
            Event::Keyboard(keyboard::Event::KeyPressed {
                key: Key::Named(Named::Enter | Named::Space),
                repeat: false,
                ..
            }) if self.focused => {
                shell.capture_event();
                return true;
            }
            _ => {}
        }
        false
    }

    /// Follow the pointer. Returns whether it needs another frame.
    fn follow(&mut self, over: bool, on: bool, now: iced::time::Instant) -> bool {
        let part = |on| if on { 1.0 } else { 0.0 };
        let hover = self.hover.toward(part(over), QUICK, now);
        // Pressing answers at once; letting go is softer.
        let response = if self.pressed { 2.0 * QUICK } else { QUICK };
        let press = self.press.toward(part(over && self.pressed), response, now);
        let switch = self
            .on
            .get_or_insert(Glide::new(part(on)))
            .toward(part(on), QUICK * 0.8, now);
        hover || press || switch
    }

    fn outline(&self, renderer: &mut Renderer, color: Color, bounds: Rectangle, radius: f32) {
        if self.focused {
            renderer.fill_quad(
                renderer::Quad {
                    bounds: bounds.expand(3.0),
                    border: border::rounded(radius + 3.0).width(2).color(color),
                    ..renderer::Quad::default()
                },
                Color::TRANSPARENT,
            );
        }
    }
}

type Look<'a> = Box<dyn Fn(&Theme, Status) -> Style + 'a>;

pub struct Button<'a> {
    content: Element<'a, Message>,
    on_press: Option<Message>,
    width: Length,
    height: Length,
    padding: Padding,
    style: Look<'a>,
    ring: fn(&Theme) -> Color,
}

pub fn button<'a>(content: impl Into<Element<'a, Message>>) -> Button<'a> {
    let content = content.into();
    let size = content.as_widget().size_hint();
    Button {
        content,
        on_press: None,
        width: size.width.fluid(),
        height: size.height.fluid(),
        padding: iced::widget::button::DEFAULT_PADDING,
        style: Box::new(style::secondary),
        ring: style::accent,
    }
}

impl<'a> Button<'a> {
    pub fn width(mut self, width: impl Into<Length>) -> Self {
        self.width = width.into();
        self
    }
    pub fn height(mut self, height: impl Into<Length>) -> Self {
        self.height = height.into();
        self
    }
    pub fn padding(mut self, padding: impl Into<Padding>) -> Self {
        self.padding = padding.into();
        self
    }
    pub fn style(mut self, style: impl Fn(&Theme, Status) -> Style + 'a) -> Self {
        self.style = Box::new(style);
        self
    }
    /// Color of the focus ring, for surfaces where the accent hardly shows.
    pub fn ring(mut self, ring: fn(&Theme) -> Color) -> Self {
        self.ring = ring;
        self
    }
    pub(super) fn on_press(self, message: Message) -> Self {
        self.on_press_maybe(Some(message))
    }
    pub(super) fn on_press_maybe(mut self, message: Option<Message>) -> Self {
        self.on_press = message;
        self
    }
}

/// A look between two others.
fn between(from: &Style, to: &Style, amount: f32) -> Style {
    let color = |style: &Style| match style.background {
        Some(Background::Color(color)) => Some(color),
        _ => None,
    };
    let background = match (color(from), color(to)) {
        (None, None) => to.background,
        (a, b) => {
            // A missing background is the other one, fully transparent.
            let a = a.or(b.map(|b| Color { a: 0.0, ..b }));
            let b = b.or(a.map(|a| Color { a: 0.0, ..a }));
            Some(mix(a.unwrap_or_default(), b.unwrap_or_default(), amount).into())
        }
    };
    let part = |from: f32, to: f32| from + (to - from) * amount;
    Style {
        background,
        text_color: mix(from.text_color, to.text_color, amount),
        border: Border {
            color: mix(from.border.color, to.border.color, amount),
            width: part(from.border.width, to.border.width),
            radius: border::radius(part(from.border.radius.top_left, to.border.radius.top_left)),
        },
        shadow: Shadow {
            color: mix(from.shadow.color, to.shadow.color, amount),
            offset: from.shadow.offset + (to.shadow.offset - from.shadow.offset) * amount,
            blur_radius: part(from.shadow.blur_radius, to.shadow.blur_radius),
        },
        snap: to.snap,
    }
}

/// Radii beyond half the height look alike, so they are cut there to change evenly.
fn visible(mut style: Style, bounds: Rectangle) -> Style {
    let most = bounds.height.min(bounds.width) / 2.0;
    style.border.radius = border::radius(style.border.radius.top_left.min(most));
    style
}

impl Widget<Message, Theme, Renderer> for Button<'_> {
    fn tag(&self) -> tree::Tag {
        tree::Tag::of::<Touch>()
    }

    fn state(&self) -> tree::State {
        tree::State::new(Touch::default())
    }

    fn children(&self) -> Vec<Tree> {
        vec![Tree::new(&self.content)]
    }

    fn diff(&self, tree: &mut Tree) {
        tree.diff_children(std::slice::from_ref(&self.content));
    }

    fn size(&self) -> Size<Length> {
        Size::new(self.width, self.height)
    }

    fn layout(
        &mut self,
        tree: &mut Tree,
        renderer: &Renderer,
        limits: &layout::Limits,
    ) -> layout::Node {
        layout::padded(limits, self.width, self.height, self.padding, |limits| {
            self.content
                .as_widget_mut()
                .layout(&mut tree.children[0], renderer, limits)
        })
    }

    fn operate(
        &mut self,
        tree: &mut Tree,
        layout: Layout<'_>,
        renderer: &Renderer,
        operation: &mut dyn Operation,
    ) {
        if self.on_press.is_some() {
            operation.focusable(None, layout.bounds(), tree.state.downcast_mut::<Touch>());
        }
        operation.container(None, layout.bounds());
        operation.traverse(&mut |operation| {
            self.content.as_widget_mut().operate(
                &mut tree.children[0],
                layout.children().next().unwrap(),
                renderer,
                operation,
            );
        });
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
        self.content.as_widget_mut().update(
            &mut tree.children[0],
            event,
            layout.children().next().unwrap(),
            cursor,
            renderer,
            clipboard,
            shell,
            viewport,
        );
        let touch = tree.state.downcast_mut::<Touch>();
        let over = self.on_press.is_some() && cursor.is_over(layout.bounds());
        if let Event::Window(window::Event::RedrawRequested(now)) = event {
            if touch.follow(over, false, *now) {
                shell.request_redraw();
            }
            return;
        }
        if shell.is_event_captured() {
            return;
        }
        if touch.activated(event, over, shell)
            && let Some(message) = &self.on_press
        {
            shell.publish(message.clone());
        }
        // The pointer came or went since the last frame.
        if matches!(event, Event::Mouse(_)) && (touch.hover.value > 0.5) != over {
            shell.request_redraw();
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
        viewport: &Rectangle,
    ) {
        let bounds = layout.bounds();
        let touch = tree.state.downcast_ref::<Touch>();
        let look = |status| visible((self.style)(theme, status), bounds);
        let look = if self.on_press.is_none() {
            look(Status::Disabled)
        } else if touch.hover.value == 0.0 && touch.press.value == 0.0 {
            look(Status::Active)
        } else {
            let hovered = between(
                &look(Status::Active),
                &look(Status::Hovered),
                touch.hover.value,
            );
            between(&hovered, &look(Status::Pressed), touch.press.value)
        };
        if look.background.is_some() || look.border.width > 0.0 || look.shadow.color.a > 0.0 {
            renderer.fill_quad(
                renderer::Quad {
                    bounds,
                    border: look.border,
                    shadow: look.shadow,
                    snap: look.snap,
                },
                look.background.unwrap_or(Color::TRANSPARENT.into()),
            );
        }
        touch.outline(
            renderer,
            (self.ring)(theme),
            bounds,
            look.border.radius.top_left,
        );
        self.content.as_widget().draw(
            &tree.children[0],
            renderer,
            theme,
            &renderer::Style {
                text_color: look.text_color,
            },
            layout.children().next().unwrap(),
            cursor,
            viewport,
        );
    }

    fn mouse_interaction(
        &self,
        _: &Tree,
        layout: Layout<'_>,
        cursor: mouse::Cursor,
        _: &Rectangle,
        _: &Renderer,
    ) -> mouse::Interaction {
        if self.on_press.is_some() && cursor.is_over(layout.bounds()) {
            mouse::Interaction::Pointer
        } else {
            mouse::Interaction::default()
        }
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
            layout.children().next().unwrap(),
            renderer,
            viewport,
            translation,
        )
    }
}

impl<'a> From<Button<'a>> for Element<'a, Message> {
    fn from(button: Button<'a>) -> Self {
        Element::new(button)
    }
}

/// An on or off switch. `message` is sent with the opposite of `on`.
pub struct Switch {
    on: bool,
    message: Option<Message>,
}

const SWITCH: Size = Size::new(52.0, 30.0);

pub fn switch<'a>(on: bool, message: Option<Message>) -> Element<'a, Message> {
    Element::new(Switch { on, message })
}

impl Widget<Message, Theme, Renderer> for Switch {
    fn tag(&self) -> tree::Tag {
        tree::Tag::of::<Touch>()
    }

    fn state(&self) -> tree::State {
        tree::State::new(Touch::default())
    }

    fn size(&self) -> Size<Length> {
        Size::new(SWITCH.width.into(), SWITCH.height.into())
    }

    fn layout(&mut self, _: &mut Tree, _: &Renderer, _: &layout::Limits) -> layout::Node {
        layout::Node::new(SWITCH)
    }

    fn operate(
        &mut self,
        tree: &mut Tree,
        layout: Layout<'_>,
        _: &Renderer,
        operation: &mut dyn Operation,
    ) {
        if self.message.is_some() {
            operation.focusable(None, layout.bounds(), tree.state.downcast_mut::<Touch>());
        }
    }

    fn update(
        &mut self,
        tree: &mut Tree,
        event: &Event,
        layout: Layout<'_>,
        cursor: mouse::Cursor,
        _: &Renderer,
        _: &mut dyn Clipboard,
        shell: &mut Shell<'_, Message>,
        _: &Rectangle,
    ) {
        let touch = tree.state.downcast_mut::<Touch>();
        let over = self.message.is_some() && cursor.is_over(layout.bounds());
        if let Event::Window(window::Event::RedrawRequested(now)) = event {
            if touch.follow(over, self.on, *now) {
                shell.request_redraw();
            }
            return;
        }
        if shell.is_event_captured() {
            return;
        }
        if touch.activated(event, over, shell)
            && let Some(message) = &self.message
        {
            shell.publish(message.clone());
        }
        if matches!(event, Event::Mouse(_)) && (touch.hover.value > 0.5) != over {
            shell.request_redraw();
        }
    }

    fn draw(
        &self,
        tree: &Tree,
        renderer: &mut Renderer,
        theme: &Theme,
        _: &renderer::Style,
        layout: Layout<'_>,
        _: mouse::Cursor,
        _: &Rectangle,
    ) {
        let bounds = layout.bounds();
        let touch = tree.state.downcast_ref::<Touch>();
        let on = touch
            .on
            .map_or(if self.on { 1.0 } else { 0.0 }, |on| on.value);
        let palette = theme.extended_palette();
        let fade = if self.message.is_some() { 1.0 } else { 0.4 };
        let accent = style::accent(theme);
        let edge = mix(
            palette.background.strongest.color,
            accent,
            on.max(touch.hover.value),
        );
        let mut quad = |bounds: Rectangle, border: Border, color: Color| {
            let quad = renderer::Quad {
                bounds,
                border,
                ..renderer::Quad::default()
            };
            renderer.fill_quad(quad, color);
        };
        quad(
            bounds,
            border::rounded(bounds.height / 2.0)
                .width(1.5)
                .color(edge.scale_alpha(fade)),
            mix(palette.background.neutral.color, accent, on).scale_alpha(fade),
        );
        // The knob grows when it is on and stretches a little under a press.
        let size = 14.0 + 7.0 * on + 2.0 * touch.press.value;
        let width = size + 4.0 * touch.press.value;
        let travel = bounds.width - bounds.height;
        let center = bounds.x + bounds.height / 2.0 + travel * on;
        quad(
            Rectangle {
                x: center - width / 2.0,
                y: bounds.center_y() - size / 2.0,
                width,
                height: size,
            },
            border::rounded(size / 2.0),
            mix(style::muted(theme), palette.primary.base.text, on).scale_alpha(fade),
        );
        touch.outline(renderer, style::accent(theme), bounds, bounds.height / 2.0);
    }

    fn mouse_interaction(
        &self,
        _: &Tree,
        layout: Layout<'_>,
        cursor: mouse::Cursor,
        _: &Rectangle,
        _: &Renderer,
    ) -> mouse::Interaction {
        if self.message.is_some() && cursor.is_over(layout.bounds()) {
            mouse::Interaction::Pointer
        } else {
            mouse::Interaction::default()
        }
    }
}

/// Gives one of Iced's own controls, which only the pointer reaches, a place in the Tab order and
/// keys of its own. Those keys stop here, even when there is nothing left to do with them.
pub struct Keys<'a> {
    content: Element<'a, Message>,
    keys: Vec<(Named, Option<Message>)>,
    radius: f32,
}

pub fn keys<'a>(
    content: impl Into<Element<'a, Message>>,
    keys: impl Into<Vec<(Named, Option<Message>)>>,
    radius: f32,
) -> Element<'a, Message> {
    Element::new(Keys {
        content: content.into(),
        keys: keys.into(),
        radius,
    })
}

impl Widget<Message, Theme, Renderer> for Keys<'_> {
    fn tag(&self) -> tree::Tag {
        tree::Tag::of::<Touch>()
    }

    fn state(&self) -> tree::State {
        tree::State::new(Touch::default())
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

    fn operate(
        &mut self,
        tree: &mut Tree,
        layout: Layout<'_>,
        renderer: &Renderer,
        operation: &mut dyn Operation,
    ) {
        operation.focusable(None, layout.bounds(), tree.state.downcast_mut::<Touch>());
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
        let touch = tree.state.downcast_mut::<Touch>();
        match event {
            Event::Mouse(mouse::Event::ButtonPressed(_))
            | Event::Touch(touch::Event::FingerPressed { .. }) => touch.focused = false,
            Event::Keyboard(keyboard::Event::KeyPressed {
                key: Key::Named(key),
                repeat,
                ..
            }) if touch.focused && !shell.is_event_captured() => {
                if let Some((_, message)) = self.keys.iter().find(|(named, _)| named == key) {
                    // A held arrow keeps going; a held Space or Enter does not.
                    if let Some(message) = message
                        && (!*repeat || matches!(key, Named::ArrowLeft | Named::ArrowRight))
                    {
                        shell.publish(message.clone());
                    }
                    shell.capture_event();
                }
            }
            _ => {}
        }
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
        self.content.as_widget().draw(
            &tree.children[0],
            renderer,
            theme,
            style,
            layout,
            cursor,
            viewport,
        );
        let bounds = layout.bounds();
        let radius = self.radius.min(bounds.height / 2.0);
        tree.state
            .downcast_ref::<Touch>()
            .outline(renderer, style::accent(theme), bounds, radius);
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
