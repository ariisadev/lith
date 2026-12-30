//! Shared look of every page: type scale, colors, icons and styled widgets.

use super::Message;
use super::controls::{self, Button};
use super::motion::{Marker, Progress};
use iced::font::{Font, Weight};
use iced::keyboard::key::Named;
#[cfg(target_os = "linux")]
use iced::widget::{Checkbox, checkbox};
use iced::widget::{
    PickList, Slider, Svg, TextInput, button, column, container, pick_list, row, rule, scrollable,
    slider, svg, text, text_input, tooltip,
};
use iced::{Alignment, Border, Color, Element, Length, Theme, border, overlay::menu};
use std::borrow::Borrow;
use std::ops::RangeInclusive;

/// The one large line on Overview.
pub const HEADLINE: f32 = 29.0;
pub const TITLE: f32 = 30.0;
pub const SECTION: f32 = 19.0;
pub const BODY: f32 = 15.0;
pub const SMALL: f32 = 14.0;
pub const TINY: f32 = 12.5;

/// Corner radii grow with the size of a shape. Controls are pills.
pub const PILL: f32 = 100.0;
pub const RADIUS: f32 = 14.0;
pub const RADIUS_PICTURE: f32 = 20.0;
pub const RADIUS_LARGE: f32 = 26.0;
pub const RADIUS_SHEET: f32 = 30.0;

/// Gaps between related items, between groups and between page sections.
pub const NEAR: f32 = 8.0;
pub const GROUP: f32 = 16.0;
pub const SECTION_GAP: f32 = 32.0;

/// Height of buttons, inputs and pickers, so mixed rows line up.
pub const CONTROL: f32 = 40.0;
pub const ICON: f32 = 20.0;

/// Rubik: soft corners, like the shapes around it. Bundled so every system looks the same.
pub const FONT: Font = Font::with_name("Rubik");
pub const MEDIUM: Font = Font {
    weight: Weight::Medium,
    ..FONT
};
pub const STRONG: Font = Font {
    weight: Weight::Bold,
    ..FONT
};
pub const FONT_FILES: [&[u8]; 3] = [
    include_bytes!("../../assets/fonts/Rubik-Regular.ttf"),
    include_bytes!("../../assets/fonts/Rubik-Medium.ttf"),
    include_bytes!("../../assets/fonts/Rubik-Bold.ttf"),
];

/// Outline icons. Some keep the reference drawing's own path data and viewBox.
macro_rules! icon {
    ($name:ident, $view:literal, $body:literal) => {
        pub const $name: &[u8] = concat!(
            r#"<svg xmlns="http://www.w3.org/2000/svg" viewBox=""#,
            $view,
            r##"" fill="none" stroke="#fff" stroke-width="1.8" stroke-linecap="round" stroke-linejoin="round">"##,
            $body,
            "</svg>"
        )
        .as_bytes();
    };
}
icon!(
    OVERVIEW,
    "0 0 22 22",
    r##"<path d="M3.500 10.300L9.700 4.600a2 2 0 0 1 2.600 0l6.200 5.700M5.300 9.200v6.300a2.500 2.500 0 0 0 2.500 2.500h6.400a2.500 2.500 0 0 0 2.500-2.500V9.200"/>"##
);
icon!(
    CLIPS,
    "0 0 22 22",
    r##"<rect x="3" y="4.500" width="16" height="13" rx="3.500"/><path d="M9.500 8.600v4.800l4-2.400z" fill="#fff"/>"##
);
icon!(
    GAMES,
    "0 0 22 22",
    r##"<path d="M7 6.500h8a4.500 4.500 0 0 1 4.300 5.800l-.9 3.200a2 2 0 0 1-3.400.7L13.500 14.500h-5L7 16.200a2 2 0 0 1-3.400-.7l-.9-3.200A4.500 4.500 0 0 1 7 6.500zM7.500 9v3M6 10.500h3M14.500 10.500v.1"/>"##
);
icon!(
    RECORDING,
    "0 0 22 22",
    r##"<circle cx="11" cy="11" r="8"/><circle cx="11" cy="11" r="2.600" fill="#fff"/>"##
);
icon!(
    SETTINGS,
    "0 0 22 22",
    r##"<path d="M3.500 7h7M15 7h3.500M3.500 15H7M11.500 15h7"/><circle cx="12.700" cy="7" r="2.200"/><circle cx="9.200" cy="15" r="2.200"/>"##
);
icon!(
    DIAGNOSTICS,
    "0 0 22 22",
    r##"<path d="M3 11.500h3.200L8.700 5.500l4.300 11 2.500-5H19"/>"##
);
icon!(
    STAR,
    "0 0 22 22",
    r##"<path fill="#fff" d="M11 3l2.5 5.2 5.7.8-4.1 4 1 5.7-5.1-2.7-5.1 2.7 1-5.7-4.1-4 5.7-.8z"/>"##
);
icon!(
    STAR_OUTLINE,
    "0 0 22 22",
    r#"<path d="M11 3l2.5 5.2 5.7.8-4.1 4 1 5.7-5.1-2.7-5.1 2.7 1-5.7-4.1-4 5.7-.8z"/>"#
);
icon!(
    PLAY,
    "0 0 22 22",
    r##"<path fill="#fff" d="M7.500 5.200v11.600a.6.6 0 0 0 .9.500l9-5.800a.6.6 0 0 0 0-1l-9-5.800a.6.6 0 0 0-.9.500z"/>"##
);
icon!(
    PAUSE,
    "0 0 22 22",
    r##"<path stroke-width="3" d="M7.700 5.500v11M14.300 5.500v11"/>"##
);
icon!(
    TRASH,
    "0 0 22 22",
    r#"<path d="M4 6.5h14M8.5 6V4h5v2M6 6.5l.8 11.5h8.4L16 6.5M9.5 10v4.5M12.5 10v4.5"/>"#
);
icon!(
    FOLDER,
    "0 0 22 22",
    r#"<path d="M3.5 17V5.5h5l2 2.5h8v9z"/>"#
);
icon!(CLOSE, "0 0 22 22", r#"<path d="M6 6l10 10M16 6L6 16"/>"#);
icon!(
    CHECK,
    "0 0 22 22",
    r#"<path stroke-width="2.4" d="M5.5 11.5l3.8 3.8 7.4-8"/>"#
);
icon!(
    UNDO,
    "0 0 22 22",
    r#"<path d="M8 5L4.5 8.5 8 12M5 8.5h7.5a4.5 4.5 0 0 1 0 9H8"/>"#
);
icon!(
    REDO,
    "0 0 22 22",
    r#"<path d="M14 5l3.5 3.5L14 12M17 8.5H9.5a4.5 4.5 0 0 0 0 9H14"/>"#
);
icon!(
    REFRESH,
    "0 0 22 22",
    r#"<path d="M17.500 11a6.500 6.500 0 1 1-2-4.700M17.500 3.500v3.500H14"/>"#
);
icon!(RIGHT, "0 0 22 22", r#"<path d="M9 5.5l5.5 5.5L9 16.5"/>"#);
icon!(DOWN, "0 0 22 22", r#"<path d="M5.5 9L11 14.5 16.5 9"/>"#);
icon!(
    SCREEN,
    "0 0 22 22",
    r#"<rect x="3" y="4.5" width="16" height="10.5" rx="1.5"/><path d="M8 18.5h6"/>"#
);
icon!(
    SPEAKER,
    "0 0 22 22",
    r#"<path d="M3.5 8.8h3.2L11 5.2v11.6l-4.3-3.6H3.500z"/><path d="M14 8.500a3.600 3.600 0 0 1 0 5M16.300 6a7 7 0 0 1 0 10"/>"#
);
icon!(
    SPEAKER_OFF,
    "0 0 22 22",
    r#"<path d="M3.5 8.8h3.2L11 5.2v11.600l-4.300-3.600H3.500zM14.500 8.800l4.400 4.400M18.900 8.800l-4.400 4.400"/>"#
);
icon!(
    MICROPHONE,
    "0 0 22 22",
    r#"<rect x="8" y="3" width="6" height="10" rx="3"/><path d="M5 10.500a6 6 0 0 0 12 0M11 16.500V19"/>"#
);
icon!(
    MICROPHONE_OFF,
    "0 0 22 22",
    r#"<path d="M14 9.500V6a3 3 0 0 0-5.700-1.300M8 8.500V10a3 3 0 0 0 4.500 2.600M5 10.500a6 6 0 0 0 9.300 5M17 10.500a6 6 0 0 1-.7 2.800M11 16.500V19M4 4l14 14"/>"#
);
icon!(
    SAVE,
    "0 0 22 22",
    r##"<path d="M11 3.500v9.500M7 9.500l4 4 4-4M4 15.500v.500a2.500 2.500 0 0 0 2.500 2.500h9a2.500 2.500 0 0 0 2.500-2.500v-.500"/>"##
);
icon!(
    SEARCH,
    "0 0 22 22",
    r##"<circle cx="9.800" cy="9.800" r="5.800"/><path d="M14.200 14.200L18.500 18.500"/>"##
);
icon!(
    MAGNET,
    "0 0 22 22",
    r##"<path d="M4.500 4v7a6.500 6.500 0 0 0 13 0V4h-4v7a2.500 2.500 0 0 1-5 0V4zM4.500 7.800h4M13.500 7.800h4"/>"##
);
icon!(
    SNAP,
    "0 0 22 22",
    r##"<path d="M11 3v16M2.500 11h5M5.500 8.500L8 11l-2.500 2.500M19.500 11h-5M16.500 8.500L14 11l2.500 2.500"/>"##
);
icon!(
    SCISSORS,
    "0 0 22 22",
    r##"<circle cx="6" cy="6" r="2.400"/><circle cx="6" cy="16" r="2.400"/><path d="M8 7.400L18.500 15.500M8 14.600L18.500 6.500"/>"##
);
icon!(
    TEXT,
    "0 0 22 22",
    r##"<path d="M5 6.500V5h12v1.500M11 5v12M8.500 17h5"/>"##
);
icon!(
    PICTURE,
    "0 0 22 22",
    r##"<rect x="3" y="4" width="16" height="14" rx="3.500"/><circle cx="8" cy="9" r="1.500"/><path d="M4 15.500l4-3.500 3 2.500 3.500-4 4 4"/>"##
);
icon!(
    MUSIC,
    "0 0 22 22",
    r##"<path d="M8 15.500V5.500l9-2v10"/><circle cx="5.800" cy="15.500" r="2.300"/><circle cx="14.800" cy="13.500" r="2.300"/>"##
);
icon!(
    START_HERE,
    "0 0 22 22",
    r##"<path d="M5 4.500v13M9 11h9M9 11l3.500-3.500M9 11l3.500 3.500"/>"##
);
icon!(
    END_HERE,
    "0 0 22 22",
    r##"<path d="M17 4.500v13M13 11H4M13 11L9.500 7.500M13 11l-3.500 3.500"/>"##
);
icon!(
    SKIP_BACK,
    "0 0 22 22",
    r##"<path d="M6 5.500v11"/><path fill="#fff" d="M16.500 6v10L9 11z"/>"##
);
icon!(
    SKIP_FORWARD,
    "0 0 22 22",
    r##"<path d="M16 5.500v11"/><path fill="#fff" d="M5.500 6v10L13 11z"/>"##
);
icon!(MINUS, "0 0 22 22", r##"<path d="M5.500 11h11"/>"##);
icon!(
    PLUS,
    "0 0 22 22",
    r##"<path d="M5.500 11h11M11 5.500v11"/>"##
);
icon!(
    LEFT,
    "0 0 22 22",
    r##"<path d="M13 5.500L7.500 11l5.500 5.500"/>"##
);
icon!(
    POWER,
    "0 0 22 22",
    r##"<path d="M11 3.500v7M6.300 6.300a6.800 6.800 0 1 0 9.400 0"/>"##
);
icon!(
    EXPORT,
    "0 0 22 22",
    r##"<path d="M11 13.500V4M7 7.500l4-4 4 4M4 13v2.500A2.500 2.500 0 0 0 6.500 18h9a2.500 2.500 0 0 0 2.500-2.500V13"/>"##
);
icon!(
    WARNING,
    "0 0 22 22",
    r#"<path d="M11 4L19 18H3zM11 9.500v4M11 15.800v.1"/>"#
);

pub fn icon<'a>(data: &'static [u8], size: f32, color: fn(&Theme) -> Color) -> Svg<'a> {
    svg(svg::Handle::from_memory(data))
        .width(size)
        .height(size)
        .style(move |theme, _| svg::Style {
            color: Some(color(theme)),
        })
}

/// Lith's logo, or its symbol alone, at the height of the symbol. Only the letters follow the theme.
pub fn logo<'a>(height: f32, letters: bool) -> Element<'a, Message> {
    let part = |data: &'static [u8], width: f32| {
        svg(svg::Handle::from_memory(data))
            .width(height * width / 80.0)
            .height(height)
    };
    // The renderer darkens the soft edge of a picture, which shows on the light theme. So the tile
    // is a shape like the others here.
    let shapes = part(include_bytes!("../../assets/brand/lith-shapes.svg"), 80.0);
    let symbol = container(shapes)
        .style(move |_| filled_shape(iced::color!(0xefeadc), height * 23.0 / 80.0));
    if !letters {
        return symbol.into();
    }
    let letters = part(include_bytes!("../../assets/brand/lith-letters.svg"), 99.0).style(
        |theme: &Theme, _| svg::Style {
            color: Some(if theme.extended_palette().is_dark {
                iced::color!(0xefeadc)
            } else {
                iced::color!(0x252320)
            }),
        },
    );
    iced::widget::row![symbol, letters].into()
}

pub fn accent(theme: &Theme) -> Color {
    theme.palette().primary
}

pub fn muted(theme: &Theme) -> Color {
    theme.extended_palette().secondary.base.color
}

pub fn body(theme: &Theme) -> Color {
    theme.palette().text
}

pub fn disabled(theme: &Theme) -> Color {
    muted(theme).scale_alpha(0.5)
}

/// The theme's opposite, for the few shapes that should stand out: ivory on the dark theme and
/// graphite on the light one.
pub fn container_color(theme: &Theme) -> Color {
    theme.extended_palette().primary.weak.color
}

pub fn on_container(theme: &Theme) -> Color {
    theme.extended_palette().primary.weak.text
}

pub fn on_container_muted(theme: &Theme) -> Color {
    on_container(theme).scale_alpha(0.76)
}

/// The accent on the inverted panel.
pub fn panel_accent(theme: &Theme) -> Color {
    theme.extended_palette().primary.strong.color
}

pub fn on_panel_accent(theme: &Theme) -> Color {
    theme.extended_palette().primary.strong.text
}

/// Trouble on the inverted panel.
pub fn panel_warning(theme: &Theme) -> Color {
    if theme.extended_palette().is_dark {
        Color::from_rgb8(0xa8, 0x62, 0x00)
    } else {
        Color::from_rgb8(0xff, 0xcb, 0x7d)
    }
}

/// Coral on the inverted panel.
pub fn panel_live(theme: &Theme) -> Color {
    if theme.extended_palette().is_dark {
        Color::from_rgb8(0xc2, 0x3f, 0x3a)
    } else {
        Color::from_rgb8(0xff, 0x9d, 0x92)
    }
}

/// Coral means that something is being written right now.
pub fn live(theme: &Theme) -> Color {
    if theme.extended_palette().is_dark {
        Color::from_rgb8(0xff, 0x9d, 0x92)
    } else {
        Color::from_rgb8(0xc2, 0x3f, 0x3a)
    }
}

pub fn success(theme: &Theme) -> Color {
    theme.palette().success
}

pub fn warning(theme: &Theme) -> Color {
    theme.palette().warning
}

pub fn failure(theme: &Theme) -> Color {
    theme.palette().danger
}

fn outline(color: Color) -> Border {
    border::rounded(PILL).width(1).color(color)
}

pub fn title<'a>(label: impl text::IntoFragment<'a>) -> iced::widget::Text<'a> {
    text(label).size(TITLE).font(STRONG)
}

pub fn section<'a>(label: impl text::IntoFragment<'a>) -> iced::widget::Text<'a> {
    text(label).size(SECTION).font(STRONG)
}

/// Muted supporting text.
pub fn note<'a>(label: impl text::IntoFragment<'a>) -> iced::widget::Text<'a> {
    text(label).size(SMALL).style(|theme| text::Style {
        color: Some(muted(theme)),
    })
}

/// One labelled setting: explanation on the left and its control on the right when there is room.
pub fn setting<'a>(
    label: &'a str,
    hint: impl text::IntoFragment<'a>,
    control: impl Into<Element<'a, Message>>,
    wide: bool,
) -> Element<'a, Message> {
    let hint = hint.into_fragment();
    let mut description = column![text(label).font(MEDIUM)].spacing(3);
    if !hint.is_empty() {
        description = description.push(note(hint));
    }
    let body: Element<'a, Message> = if wide {
        row![
            description.width(Length::Fill),
            container(control).width(300).align_right(300)
        ]
        .spacing(SECTION_GAP)
        .align_y(Alignment::Center)
        .into()
    } else {
        column![description, control.into()].spacing(10).into()
    };
    container(body).padding([14, 0]).width(Length::Fill).into()
}

/// Something worth knowing in a group of settings, without a control.
pub fn fact<'a>(label: &'a str, hint: &'a str) -> Element<'a, Message> {
    container(column![text(label).font(MEDIUM), note(hint)].spacing(3))
        .padding([14, 0])
        .width(Length::Fill)
        .into()
}

/// A setting that is only on or off: the switch stays beside its label at any width.
pub fn switch<'a>(
    label: &'a str,
    hint: impl text::IntoFragment<'a>,
    on: bool,
    toggle: impl Fn(bool) -> Message + 'a,
) -> Element<'a, Message> {
    let hint = hint.into_fragment();
    let mut description = column![text(label).font(MEDIUM)]
        .spacing(3)
        .width(Length::Fill);
    if !hint.is_empty() {
        description = description.push(note(hint));
    }
    container(
        row![description, controls::switch(on, Some(toggle(!on)))]
            .spacing(SECTION_GAP)
            .align_y(Alignment::Center),
    )
    .padding([14, 0])
    .into()
}

/// Settings that belong together, on one raised surface with hairlines between them.
pub fn group<'a>(
    heading: &'a str,
    items: impl IntoIterator<Item = Element<'a, Message>>,
) -> Element<'a, Message> {
    let mut list = column![];
    for (index, item) in items.into_iter().enumerate() {
        if index > 0 {
            list = list.push(line());
        }
        list = list.push(item);
    }
    let body = container(list).padding([8, 24]).style(surface);
    if heading.is_empty() {
        body.into()
    } else {
        column![section(heading), body].spacing(12).into()
    }
}

/// One choice out of a few, all visible at once. The mark slides to the one that is chosen.
pub fn segments<'a, T: PartialEq + 'a>(
    options: impl IntoIterator<Item = (impl text::IntoFragment<'a>, T)>,
    selected: &T,
    on_select: impl Fn(T) -> Message,
) -> Element<'a, Message> {
    let mut chosen = None;
    let options: Vec<Element<'a, Message>> = options
        .into_iter()
        .enumerate()
        .map(|(index, (label, value))| {
            let active = value == *selected;
            if active {
                chosen = Some(index);
            }
            controls::button(
                text(label)
                    .size(SMALL)
                    .font(MEDIUM)
                    .width(Length::Fill)
                    .center()
                    .wrapping(text::Wrapping::None),
            )
            .padding([7, 4])
            .width(Length::Fill)
            .style(move |theme, status| segment(theme, status, active))
            .on_press(on_select(value))
            .into()
        })
        .collect();
    let count = options.len();
    let mark = iced::widget::responsive(move |size| match chosen {
        Some(index) => {
            let width = size.width / count as f32;
            iced::widget::Canvas::new(Marker {
                at: width * index as f32,
                size: iced::Size::new(width, size.height),
                vertical: false,
                color: accent,
            })
            .width(size.width)
            .height(size.height)
            .into()
        }
        None => iced::widget::space().into(),
    });
    container(iced::widget::stack![row(options)].push_under(mark))
        .padding(4)
        .style(|theme| container::Style {
            background: Some(theme.extended_palette().background.neutral.color.into()),
            border: border::rounded(PILL),
            ..Default::default()
        })
        .into()
}

fn segment(theme: &Theme, status: button::Status, active: bool) -> button::Style {
    let palette = theme.extended_palette();
    let background =
        (!active && pressed_or_hovered(status)).then(|| palette.background.strong.color.into());
    button::Style {
        background,
        text_color: if active {
            palette.primary.base.text
        } else {
            theme.palette().text
        },
        border: shape(status),
        ..Default::default()
    }
}

/// A short explanation that appears beside a control.
pub fn tip<'a>(
    content: impl Into<Element<'a, Message>>,
    label: impl text::IntoFragment<'a>,
    position: tooltip::Position,
) -> Element<'a, Message> {
    tooltip(
        content,
        container(text(label).size(TINY))
            .padding([7, 13])
            .style(floating),
        position,
    )
    .gap(6)
    .into()
}

/// A square button that shows only an icon; its name is in the tooltip.
pub fn icon_button<'a>(
    data: &'static [u8],
    label: impl text::IntoFragment<'a>,
    color: fn(&Theme) -> Color,
    message: Option<Message>,
) -> Element<'a, Message> {
    let color = if message.is_some() { color } else { disabled };
    tip(
        controls::button(
            container(icon(data, ICON, color))
                .center_x(Length::Fill)
                .center_y(Length::Fill),
        )
        .padding(0)
        .width(CONTROL)
        .height(CONTROL)
        .style(quiet)
        .on_press_maybe(message),
        label,
        tooltip::Position::Bottom,
    )
}

/// An icon that stays pressed while something is on.
pub fn icon_switch<'a>(
    data: &'static [u8],
    on: bool,
    label: &'static str,
    message: Option<Message>,
) -> Element<'a, Message> {
    let color = match (message.is_some(), on) {
        (false, _) => disabled,
        (true, true) => accent,
        (true, false) => muted,
    };
    tip(
        controls::button(
            container(icon(data, ICON, color))
                .center_x(Length::Fill)
                .center_y(Length::Fill),
        )
        .padding(0)
        .width(CONTROL)
        .height(CONTROL)
        .style(if on { secondary } else { quiet })
        .on_press_maybe(message),
        label,
        tooltip::Position::Bottom,
    )
}

/// An icon followed by its label.
pub fn labelled_icon<'a>(
    data: &'static [u8],
    label: impl text::IntoFragment<'a>,
    color: fn(&Theme) -> Color,
) -> Element<'a, Message> {
    row![icon(data, 16.0, color), text(label).size(SMALL)]
        .spacing(7)
        .align_y(Alignment::Center)
        .into()
}

pub fn line<'a>() -> rule::Rule<'a, Theme> {
    rule::horizontal(1).style(rule_style)
}

fn rule_style(theme: &Theme) -> rule::Style {
    rule::Style {
        color: theme.extended_palette().background.neutral.color,
        radius: 0.0.into(),
        fill_mode: rule::FillMode::Full,
        snap: true,
    }
}

/// A small status dot.
pub fn dot<'a>(color: fn(&Theme) -> Color) -> Element<'a, Message> {
    container(iced::widget::space())
        .width(10)
        .height(10)
        .style(move |theme| filled_shape(color(theme), PILL))
        .into()
}

/// A plain filled shape.
pub fn filled_shape(color: Color, radius: f32) -> container::Style {
    container::Style {
        background: Some(color.into()),
        border: border::rounded(radius),
        ..Default::default()
    }
}

/// A raised container for related things.
pub fn surface(theme: &Theme) -> container::Style {
    filled_shape(theme.extended_palette().background.weak.color, RADIUS_LARGE)
}

/// The large inverted shape that holds the recorder.
pub fn hero(theme: &Theme) -> container::Style {
    container::Style {
        text_color: Some(on_container(theme)),
        ..filled_shape(container_color(theme), RADIUS_SHEET)
    }
}

/// The page itself: a sheet that lies on the window's backdrop.
pub fn sheet(theme: &Theme) -> container::Style {
    container::Style {
        shadow: iced::Shadow {
            color: Color::BLACK.scale_alpha(0.14),
            offset: iced::Vector::new(0.0, 2.0),
            blur_radius: 14.0,
        },
        ..filled_shape(theme.palette().background, RADIUS_SHEET)
    }
}

/// Where tracks lie in Studio, one tone below the page.
pub fn well(theme: &Theme) -> container::Style {
    filled_shape(
        theme.extended_palette().background.weakest.color,
        RADIUS_LARGE,
    )
}

/// The sidebar sits one tone below the page.
pub fn recessed(theme: &Theme) -> container::Style {
    container::Style {
        background: Some(theme.extended_palette().background.weakest.color.into()),
        ..Default::default()
    }
}

/// Tooltips and messages: inverted, so they are never mistaken for the page.
pub fn floating(theme: &Theme) -> container::Style {
    container::Style {
        background: Some(container_color(theme).into()),
        text_color: Some(on_container(theme)),
        border: border::rounded(RADIUS_PICTURE),
        shadow: iced::Shadow {
            color: Color::BLACK.scale_alpha(0.32),
            offset: iced::Vector::new(0.0, 6.0),
            blur_radius: 22.0,
        },
        ..Default::default()
    }
}

/// Behind a video, black in both themes like any player.
pub fn stage(_: &Theme) -> container::Style {
    container::Style {
        background: Some(Color::from_rgb8(0x0d, 0x0d, 0x0c).into()),
        text_color: Some(on_picture(&Theme::Dark)),
        border: border::rounded(RADIUS_PICTURE),
        ..Default::default()
    }
}

/// A thumbnail or video that has not loaded.
pub fn placeholder(theme: &Theme) -> container::Style {
    filled_shape(
        theme.extended_palette().background.neutral.color,
        RADIUS_PICTURE,
    )
}

/// Darkens the lower part of a picture so its title can be read.
pub fn scrim(_: &Theme) -> container::Style {
    let shade = |alpha| Color::from_rgba8(0x10, 0x0f, 0x0e, alpha);
    container::Style {
        background: Some(
            iced::gradient::Linear::new(iced::Radians(std::f32::consts::PI))
                .add_stop(0.35, shade(0.0))
                .add_stop(1.0, shade(0.86))
                .into(),
        ),
        text_color: Some(on_picture(&Theme::Dark)),
        border: border::rounded(RADIUS_PICTURE),
        ..Default::default()
    }
}

/// Label laid over a thumbnail.
pub fn badge(_: &Theme) -> container::Style {
    container::Style {
        background: Some(Color::from_rgba8(0x14, 0x13, 0x12, 0.74).into()),
        text_color: Some(on_picture(&Theme::Dark)),
        border: border::rounded(PILL),
        ..Default::default()
    }
}

/// Blocks on the timeline, one color for each kind.
pub const TITLE_TRACK: Color = Color::from_rgb8(0xff, 0xcb, 0x91);
pub const PICTURE_TRACK: Color = Color::from_rgb8(0x9f, 0xd3, 0xff);
pub const MUSIC_TRACK: Color = Color::from_rgb8(0xff, 0xb3, 0xc7);

/// Colors that tell games apart, taken from around the lavender rather than the whole rainbow.
const GAME_COLORS: [(u8, u8, u8); 6] = [
    (0xc9, 0xb6, 0xff),
    (0xff, 0xb3, 0xc7),
    (0x9f, 0xd3, 0xff),
    (0xff, 0xcb, 0x91),
    (0xa8, 0xe0, 0xc2),
    (0xf0, 0xb2, 0xf5),
];

/// A game's initial on a color of its own.
pub fn monogram<'a>(game: &str, size: f32) -> Element<'a, Message> {
    let hash = game
        .bytes()
        .fold(0_u32, |hash, byte| hash.wrapping_mul(31) + u32::from(byte));
    let (red, green, blue) = GAME_COLORS[hash as usize % GAME_COLORS.len()];
    let initial = game
        .chars()
        .next()
        .unwrap_or('?')
        .to_uppercase()
        .to_string();
    container(
        text(initial)
            .size(size * 0.54)
            .font(STRONG)
            .line_height(1.0),
    )
    .center(size)
    .style(move |_| container::Style {
        text_color: Some(Color::from_rgb8(0x24, 0x18, 0x3d)),
        ..filled_shape(Color::from_rgb8(red, green, blue), size * 0.34)
    })
    .into()
}

/// An empty cairn, for places that have nothing yet.
pub const CAIRN: &[u8] = br##"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 200 150"><g fill="#fff"><path opacity=".22" d="M34 128c0-13 26-20 66-20s67 7 67 20-28 17-67 17-66-5-66-17z"/><path opacity=".42" d="M52 98c-2-13 20-20 50-20s48 8 47 20-20 16-49 16-46-4-48-16z"/><path opacity=".66" d="M68 67c-1-11 14-17 35-17s33 7 32 17-14 14-34 14-32-4-33-14z"/><path d="M83 38c0-9 8-14 19-14s18 6 18 14-8 12-19 12-18-4-18-12z"/></g></svg>"##;

pub fn cairn<'a>(size: f32) -> Svg<'a> {
    svg(svg::Handle::from_memory(CAIRN))
        .width(size)
        .height(size * 0.75)
        .style(|theme, _| svg::Style {
            color: Some(accent(theme)),
        })
}

/// Icons drawn on a badge, which is dark in both themes.
pub fn on_picture(_: &Theme) -> Color {
    Color::from_rgb8(0xf7, 0xf1, 0xe5)
}

pub fn favorite(_: &Theme) -> Color {
    Color::from_rgb8(0xff, 0xcb, 0x7d)
}

/// A small round button that lies on a picture.
pub fn picture_button<'a>(
    data: &'static [u8],
    label: &'a str,
    message: Option<Message>,
) -> Element<'a, Message> {
    tip(
        controls::button(container(icon(data, 18.0, on_picture)).center(Length::Fill))
            .padding(0)
            .width(36)
            .height(36)
            .style(on_image)
            .on_press_maybe(message),
        label,
        tooltip::Position::Bottom,
    )
}

pub fn on_accent(theme: &Theme) -> Color {
    theme.extended_palette().primary.base.text
}

/// The box that shows whether a clip belongs to a multiple selection.
pub fn mark(theme: &Theme, marked: bool) -> container::Style {
    let mut style = badge(theme);
    if marked {
        style.background = Some(accent(theme).into());
    } else {
        style.border = style.border.width(1.5).color(on_picture(theme));
    }
    style
}

/// Outline that marks the selected thumbnail.
pub fn selection(theme: &Theme) -> container::Style {
    container::Style {
        border: border::rounded(RADIUS_PICTURE)
            .width(3.5)
            .color(accent(theme)),
        ..Default::default()
    }
}

pub fn scrollbar() -> scrollable::Scrollbar {
    scrollable::Scrollbar::new().width(8).scroller_width(8)
}

pub fn scroll<'a>(content: impl Into<Element<'a, Message>>) -> scrollable::Scrollable<'a, Message> {
    let vertical = scrollable::Direction::Vertical(scrollbar());
    scrollable(content)
        .direction(vertical)
        .style(|theme: &Theme, status| {
            let background = theme.extended_palette().background;
            let mut style = scrollable::default(theme, status);
            let active = !matches!(status, scrollable::Status::Active { .. });
            for rail in [&mut style.vertical_rail, &mut style.horizontal_rail] {
                rail.background = None;
                rail.scroller.border = border::rounded(PILL);
                rail.scroller.background = if active {
                    background.strongest.color.into()
                } else {
                    background.stronger.color.into()
                };
            }
            style
        })
}

pub fn action<'a>(
    label: impl text::IntoFragment<'a>,
    style: fn(&Theme, button::Status) -> button::Style,
) -> Button<'a> {
    controls::button(
        text(label)
            .size(SMALL)
            .font(MEDIUM)
            .wrapping(text::Wrapping::None)
            .height(Length::Fill)
            .align_y(Alignment::Center),
    )
    .padding([0, 18])
    .height(CONTROL)
    .style(style)
}

/// A button with an icon before its label.
pub fn icon_action<'a>(
    data: &'static [u8],
    label: impl text::IntoFragment<'a>,
    style: fn(&Theme, button::Status) -> button::Style,
    color: fn(&Theme) -> Color,
) -> Button<'a> {
    controls::button(
        row![
            icon(data, ICON, color),
            text(label)
                .size(SMALL)
                .font(MEDIUM)
                .wrapping(text::Wrapping::None)
        ]
        .spacing(8)
        .height(Length::Fill)
        .align_y(Alignment::Center),
    )
    .padding(iced::Padding::from([0, 18]).left(14))
    .height(CONTROL)
    .style(style)
}

/// A button that also names the key that does the same.
pub fn keyed_action<'a>(
    label: impl text::IntoFragment<'a>,
    key: impl text::IntoFragment<'a>,
    style: fn(&Theme, button::Status) -> button::Style,
) -> Button<'a> {
    controls::button(
        row![
            text(label)
                .size(BODY)
                .font(MEDIUM)
                .wrapping(text::Wrapping::None),
            text(key).size(TINY).wrapping(text::Wrapping::None),
        ]
        .spacing(10)
        .height(Length::Fill)
        .align_y(Alignment::Center),
    )
    .padding([0, 20])
    .height(44)
    .style(style)
}

/// A button as wide as its column that shows only an icon.
pub fn wide_icon_action<'a>(
    data: &'static [u8],
    style: fn(&Theme, button::Status) -> button::Style,
    color: fn(&Theme) -> Color,
) -> Button<'a> {
    controls::button(container(icon(data, ICON, color)).center(Length::Fill))
        .padding(0)
        .width(Length::Fill)
        .height(CONTROL)
        .style(style)
}

/// A button as wide as its column.
pub fn wide_action<'a>(
    label: impl text::IntoFragment<'a>,
    style: fn(&Theme, button::Status) -> button::Style,
) -> Button<'a> {
    controls::button(
        text(label)
            .size(SMALL)
            .font(MEDIUM)
            .wrapping(text::Wrapping::None)
            .center()
            .width(Length::Fill)
            .height(Length::Fill),
    )
    .padding([0, 8])
    .width(Length::Fill)
    .height(CONTROL)
    .style(style)
}

/// A button that reads as text inside a line.
pub fn text_link<'a>(label: impl text::IntoFragment<'a>) -> Button<'a> {
    controls::button(text(label).size(SMALL).font(MEDIUM))
        .padding(0)
        .style(link)
}

fn faded(mut style: button::Style, status: button::Status) -> button::Style {
    if status == button::Status::Disabled {
        style.background = style.background.map(|color| color.scale_alpha(0.4));
        style.text_color = style.text_color.scale_alpha(0.5);
        style.border.color = style.border.color.scale_alpha(0.5);
    }
    style
}

fn pressed_or_hovered(status: button::Status) -> bool {
    matches!(status, button::Status::Hovered | button::Status::Pressed)
}

/// Controls are pills that square up a little under the pointer's press.
fn shape(status: button::Status) -> Border {
    border::rounded(if status == button::Status::Pressed {
        RADIUS
    } else {
        PILL
    })
}

fn filled(_: &Theme, status: button::Status, color: Color, text_color: Color) -> button::Style {
    let hovered = status == button::Status::Hovered;
    let color = if pressed_or_hovered(status) {
        iced::theme::palette::mix(color, text_color, 0.1)
    } else {
        color
    };
    faded(
        button::Style {
            background: Some(color.into()),
            text_color,
            border: shape(status),
            shadow: if hovered {
                iced::Shadow {
                    color: Color::BLACK.scale_alpha(0.22),
                    offset: iced::Vector::new(0.0, 3.0),
                    blur_radius: 10.0,
                }
            } else {
                iced::Shadow::default()
            },
            ..Default::default()
        },
        status,
    )
}

pub fn primary(theme: &Theme, status: button::Status) -> button::Style {
    let pair = theme.extended_palette().primary.base;
    filled(theme, status, pair.color, pair.text)
}

pub fn destructive(theme: &Theme, status: button::Status) -> button::Style {
    let pair = theme.extended_palette().danger.base;
    filled(theme, status, pair.color, pair.text)
}

/// Tonal button for everything that is not the main action.
pub fn secondary(theme: &Theme, status: button::Status) -> button::Style {
    let background = theme.extended_palette().background;
    faded(
        button::Style {
            background: Some(
                if pressed_or_hovered(status) {
                    background.stronger.color
                } else {
                    background.strong.color
                }
                .into(),
            ),
            text_color: theme.palette().text,
            border: shape(status),
            ..Default::default()
        },
        status,
    )
}

/// Button on the inverted panel, a tint of its own text color.
pub fn on_hero(theme: &Theme, status: button::Status) -> button::Style {
    let text = on_container(theme);
    let strength = if pressed_or_hovered(status) {
        0.24
    } else {
        0.13
    };
    faded(
        button::Style {
            background: Some(text.scale_alpha(strength).into()),
            text_color: text,
            border: shape(status),
            ..Default::default()
        },
        status,
    )
}

/// The main action on the inverted panel.
pub fn panel_primary(theme: &Theme, status: button::Status) -> button::Style {
    filled(theme, status, panel_accent(theme), on_panel_accent(theme))
}

/// Button that starts or stops writing to disk.
pub fn on_air(theme: &Theme, status: button::Status) -> button::Style {
    let text = if theme.extended_palette().is_dark {
        Color::WHITE
    } else {
        Color::from_rgb8(0x4a, 0x10, 0x10)
    };
    filled(theme, status, panel_live(theme), text)
}

/// Icon button that lies on a picture.
pub fn on_image(_: &Theme, status: button::Status) -> button::Style {
    let shade = if pressed_or_hovered(status) {
        Color::from_rgb8(0x5a, 0x55, 0x4f)
    } else {
        Color::from_rgba8(0x14, 0x13, 0x12, 0.74)
    };
    button::Style {
        background: Some(shade.into()),
        border: shape(status),
        ..Default::default()
    }
}

/// Tonal button that leads to a destructive step.
pub fn danger(theme: &Theme, status: button::Status) -> button::Style {
    let mut style = secondary(theme, status);
    style.text_color = if status == button::Status::Disabled {
        failure(theme).scale_alpha(0.5)
    } else {
        failure(theme)
    };
    style
}

/// A filter or mode that is switched on.
pub fn chosen(theme: &Theme, status: button::Status) -> button::Style {
    let text = on_container(theme);
    filled(theme, status, container_color(theme), text)
}

/// No surface until it is pointed at.
pub fn quiet(theme: &Theme, status: button::Status) -> button::Style {
    button::Style {
        background: pressed_or_hovered(status)
            .then(|| theme.extended_palette().background.strong.color.into()),
        text_color: theme.palette().text,
        border: shape(status),
        ..Default::default()
    }
}

pub fn link(theme: &Theme, status: button::Status) -> button::Style {
    button::Style {
        text_color: if pressed_or_hovered(status) {
            theme.palette().text
        } else {
            accent(theme)
        },
        ..Default::default()
    }
}

/// A card that is one large button: only its focus ring shows, with the picture's corners.
pub fn picture(theme: &Theme, _: button::Status) -> button::Style {
    button::Style {
        text_color: theme.palette().text,
        border: border::rounded(RADIUS_PICTURE),
        ..Default::default()
    }
}

/// Unframed clickable content such as cards and list rows.
pub fn plain(theme: &Theme, status: button::Status) -> button::Style {
    button::Style {
        text_color: if pressed_or_hovered(status) {
            accent(theme)
        } else {
            theme.palette().text
        },
        ..Default::default()
    }
}

/// Navigation items; the pill behind the current one is drawn separately so that it can slide.
pub fn nav(theme: &Theme, status: button::Status, active: bool) -> button::Style {
    button::Style {
        background: (!active && pressed_or_hovered(status))
            .then(|| theme.palette().text.scale_alpha(0.07).into()),
        text_color: if active {
            on_container(theme)
        } else {
            theme.palette().text
        },
        border: shape(status),
        ..Default::default()
    }
}

pub fn input<'a>(placeholder: &str, value: &str) -> TextInput<'a, Message> {
    text_input(placeholder, value)
        .size(SMALL)
        .padding([11, 18])
        .style(|theme: &Theme, status| {
            let palette = theme.extended_palette();
            let disabled = status == text_input::Status::Disabled;
            text_input::Style {
                background: palette.background.neutral.color.into(),
                border: match status {
                    text_input::Status::Focused { .. } => outline(accent(theme)).width(2),
                    text_input::Status::Hovered => outline(palette.background.strongest.color),
                    _ => outline(palette.background.neutral.color),
                },
                icon: muted(theme),
                placeholder: muted(theme),
                value: if disabled {
                    muted(theme)
                } else {
                    theme.palette().text
                },
                selection: accent(theme).scale_alpha(0.35),
            }
        })
}

pub fn select<'a, T, L, V>(
    options: L,
    selected: Option<V>,
    on_selected: impl Fn(T) -> Message + 'a,
) -> Select<'a, T, L, V>
where
    T: ToString + PartialEq + Clone + 'a,
    L: Borrow<[T]> + 'a,
    V: Borrow<T> + 'a,
{
    // The arrows choose the neighbour; only the pointer can open the list.
    let (previous, next) = {
        let options = options.borrow();
        let at = selected.as_ref().and_then(|selected| {
            options
                .iter()
                .position(|option| option == selected.borrow())
        });
        let choose = |index: usize| options.get(index).cloned().map(&on_selected);
        (
            at.and_then(|at| choose(at.checked_sub(1)?)),
            choose(at.map_or(0, |at| at + 1)),
        )
    };
    let list = pick_list(options, selected, on_selected)
        .text_size(SMALL)
        .padding([10, 18])
        .style(|theme: &Theme, status| {
            let background = theme.extended_palette().background;
            pick_list::Style {
                text_color: theme.palette().text,
                placeholder_color: muted(theme),
                handle_color: muted(theme),
                background: background.neutral.color.into(),
                border: match status {
                    pick_list::Status::Active => outline(background.neutral.color),
                    pick_list::Status::Hovered => outline(background.strongest.color),
                    pick_list::Status::Opened { .. } => outline(accent(theme)).width(2),
                },
            }
        })
        .menu_style(|theme| {
            let background = theme.extended_palette().background;
            menu::Style {
                background: background.strong.color.into(),
                border: border::rounded(RADIUS),
                text_color: theme.palette().text,
                selected_text_color: theme.palette().text,
                selected_background: background.stronger.color.into(),
                shadow: Default::default(),
            }
        });
    // Up, Down and Enter would otherwise reach the page, where they pick and open clips.
    let [left, right] = arrows(previous.clone(), next.clone());
    Select {
        list,
        keys: [
            left,
            right,
            (Named::ArrowUp, previous),
            (Named::ArrowDown, next),
            (Named::Enter, None),
        ],
    }
}

fn arrows(previous: Option<Message>, next: Option<Message>) -> [(Named, Option<Message>); 2] {
    [(Named::ArrowLeft, previous), (Named::ArrowRight, next)]
}

/// A pick list that the keyboard can use as well.
pub struct Select<'a, T, L, V>
where
    T: ToString + PartialEq + Clone,
    L: Borrow<[T]> + 'a,
    V: Borrow<T> + 'a,
{
    list: PickList<'a, T, L, V, Message>,
    keys: [(Named, Option<Message>); 5],
}

impl<'a, T, L, V> Select<'a, T, L, V>
where
    T: ToString + PartialEq + Clone,
    L: Borrow<[T]> + 'a,
    V: Borrow<T> + 'a,
{
    pub fn width(mut self, width: impl Into<Length>) -> Self {
        self.list = self.list.width(width);
        self
    }
    pub fn placeholder(mut self, placeholder: impl Into<String>) -> Self {
        self.list = self.list.placeholder(placeholder);
        self
    }
}

impl<'a, T, L, V> From<Select<'a, T, L, V>> for Element<'a, Message>
where
    T: ToString + PartialEq + Clone + 'a,
    L: Borrow<[T]> + 'a,
    V: Borrow<T> + 'a,
{
    fn from(select: Select<'a, T, L, V>) -> Self {
        controls::keys(select.list, select.keys, PILL)
    }
}

#[cfg(target_os = "linux")]
pub fn check<'a>(checked: bool, label: impl text::IntoFragment<'a>) -> Checkbox<'a, Message> {
    checkbox(checked)
        .label(label)
        .size(20)
        .text_size(SMALL)
        .style(|theme: &Theme, status| {
            let palette = theme.extended_palette();
            let (checked, alpha, edge) = match status {
                checkbox::Status::Active { is_checked } => {
                    (is_checked, 1.0, palette.background.strongest.color)
                }
                checkbox::Status::Hovered { is_checked } => (is_checked, 1.0, accent(theme)),
                checkbox::Status::Disabled { is_checked } => {
                    (is_checked, 0.4, palette.background.strongest.color)
                }
            };
            let fill = if checked {
                accent(theme)
            } else {
                palette.background.weak.color
            };
            checkbox::Style {
                background: fill.scale_alpha(alpha).into(),
                icon_color: palette.primary.base.text,
                border: Border {
                    radius: 6.0.into(),
                    ..outline(if checked { accent(theme) } else { edge }.scale_alpha(alpha))
                },
                text_color: Some(if alpha < 1.0 {
                    muted(theme)
                } else {
                    theme.palette().text
                }),
            }
        })
}

pub fn slide<'a>(
    range: RangeInclusive<f32>,
    value: f32,
    on_change: impl Fn(f32) -> Message + 'a,
) -> Slide<'a> {
    let on_change = std::rc::Rc::new(on_change);
    let published = on_change.clone();
    let slider = slider(range.clone(), value, move |value| published(value))
        .height(26)
        .style(|theme: &Theme, status| {
            let palette = theme.extended_palette();
            slider::Style {
                rail: slider::Rail {
                    backgrounds: (
                        accent(theme).into(),
                        palette.background.stronger.color.into(),
                    ),
                    width: 8.0,
                    border: border::rounded(PILL),
                },
                handle: slider::Handle {
                    // A bar rather than a ball, so the value under it stays visible.
                    shape: slider::HandleShape::Rectangle {
                        width: 5,
                        border_radius: 3.0.into(),
                    },
                    background: if status == slider::Status::Active {
                        accent(theme).into()
                    } else {
                        theme.palette().text.into()
                    },
                    border_width: 0.0,
                    border_color: Color::TRANSPARENT,
                },
            }
        });
    Slide {
        slider,
        range,
        value,
        step: 1.0,
        on_change: Box::new(move |value| on_change(value)),
    }
}

/// A slider that the keyboard can use as well.
pub struct Slide<'a> {
    slider: Slider<'a, f32, Message>,
    range: RangeInclusive<f32>,
    value: f32,
    step: f32,
    on_change: Box<dyn Fn(f32) -> Message + 'a>,
}

impl<'a> Slide<'a> {
    pub fn step(mut self, step: f32) -> Self {
        self.slider = self.slider.step(step);
        self.step = step;
        self
    }
    pub fn width(mut self, width: impl Into<Length>) -> Self {
        self.slider = self.slider.width(width);
        self
    }
}

impl<'a> From<Slide<'a>> for Element<'a, Message> {
    fn from(slide: Slide<'a>) -> Self {
        let (from, to) = slide.range.into_inner();
        // Twenty presses cross the whole range.
        let step = ((to - from) / 20.0).round().max(slide.step);
        let change = |to: f32| (to != slide.value).then(|| (slide.on_change)(to));
        let keys = arrows(
            change((slide.value - step).max(from)),
            change((slide.value + step).min(to)),
        );
        controls::keys(slide.slider, keys, PILL)
    }
}

pub fn progress<'a>(range: RangeInclusive<f32>, value: f32) -> Element<'a, Message> {
    let part = (value - range.start()) / (range.end() - range.start()).max(f32::EPSILON);
    iced::widget::Canvas::new(Progress { part })
        .width(Length::Fill)
        .height(6)
        .into()
}

pub fn size(bytes: u64) -> String {
    let bytes = bytes as f64;
    if bytes >= 1e9 {
        format!("{:.1} GB", bytes / 1e9)
    } else if bytes >= 1e6 {
        format!("{:.1} MB", bytes / 1e6)
    } else {
        format!("{:.0} kB", bytes / 1e3)
    }
}

pub fn clock(seconds: f64) -> String {
    let seconds = seconds.max(0.0) as u64;
    match seconds / 3600 {
        0 => format!("{}:{:02}", seconds / 60, seconds % 60),
        hours => format!("{hours}:{:02}:{:02}", seconds / 60 % 60, seconds % 60),
    }
}

/// A length of time in words, such as "30 seconds" or "1 min 30 s".
pub fn span(seconds: u64) -> String {
    match (seconds / 60, seconds % 60) {
        (0, 1) => "1 second".into(),
        (0, seconds) => format!("{seconds} seconds"),
        (1, 0) => "1 minute".into(),
        (minutes, 0) => format!("{minutes} minutes"),
        (minutes, seconds) => format!("{minutes} min {seconds} s"),
    }
}

/// The end of a sentence about the replay: "last minute" or "last 30 seconds".
pub fn last(seconds: u64) -> String {
    if seconds == 60 {
        "last minute".into()
    } else {
        format!("last {}", span(seconds))
    }
}

/// Relative age of a Unix timestamp; the standard library cannot resolve the local time zone.
pub fn ago(unix_seconds: u64) -> String {
    let age = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_or(0, |now| now.as_secs())
        .saturating_sub(unix_seconds);
    match age {
        0..60 => "Just now".into(),
        60..3600 => format!("{} min ago", age / 60),
        3600..7200 => "1 hour ago".into(),
        7200..86400 => format!("{} hours ago", age / 3600),
        86400..172_800 => "Yesterday".into(),
        172_800..5_184_000 => format!("{} days ago", age / 86400),
        _ => format!("{} months ago", age / 2_592_000),
    }
}
