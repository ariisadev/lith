//! The shape and size of the finished video. The preview and FFmpeg take their numbers from
//! here, so that both show the same picture.

use serde::{Deserialize, Serialize};

pub(crate) const MAX_ZOOM: u16 = 300;
pub(crate) const MIDDLE: u16 = 5_000;

#[derive(Debug, Clone, Copy, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub(crate) enum Aspect {
    /// 9:16
    Tall,
    Square,
    /// 16:9
    Wide,
}

/// A shape other than the video's own, and how the video lies in it.
#[derive(Debug, Clone, Copy, Serialize, Deserialize, PartialEq, Eq)]
pub(crate) struct Framing {
    pub aspect: Aspect,
    /// Show the whole picture with black around it, instead of filling the shape.
    pub fit: bool,
    /// Around a fitted picture: a soft, dim copy of it instead of black.
    #[serde(default)]
    pub blur: bool,
    /// Percent, from filling the shape exactly.
    pub zoom: u16,
    /// Which part is kept: 0 is the left or the top, 10 000 the right or the bottom.
    pub x: u16,
    pub y: u16,
}

impl Framing {
    pub fn new(aspect: Aspect) -> Self {
        Self {
            aspect,
            fit: false,
            blur: false,
            zoom: 100,
            x: MIDDLE,
            y: MIDDLE,
        }
    }

    pub fn is_valid(self) -> bool {
        (100..=MAX_ZOOM).contains(&self.zoom) && self.x <= 10_000 && self.y <= 10_000
    }
}

/// How large and how good an export is.
#[derive(Debug, Clone, Copy, Default, Serialize, Deserialize, PartialEq, Eq)]
#[serde(default)]
pub(crate) struct Export {
    /// The most pixels on the short side, or those of the video.
    pub size: Option<u32>,
    pub quality: Quality,
}

#[derive(Debug, Clone, Copy, Default, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub(crate) enum Quality {
    Small,
    #[default]
    Good,
    Best,
}

impl Quality {
    pub fn crf(self) -> &'static str {
        match self {
            Self::Small => "26",
            Self::Good => "20",
            Self::Best => "17",
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct Area {
    pub x: u32,
    pub y: u32,
    pub width: u32,
    pub height: u32,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct Layout {
    pub source: (u32, u32),
    /// Width and height of the finished video.
    pub size: (u32, u32),
    /// The part of the source that is seen.
    pub from: Area,
    /// Where it lies in the finished video. The rest is black, or what `soft` says.
    pub to: Area,
    /// For a soft background: the part of the source that would fill the shape, and the few
    /// pixels it is shrunk to before it is stretched over the whole video.
    pub soft: Option<(Area, (u32, u32))>,
}

/// The short side of a soft background before it is stretched.
const SOFT: f64 = 24.0;
/// How bright a soft background is left.
pub(crate) const DIM: f64 = 0.5;

/// Whether FFmpeg, which turns a video as its file asks, swaps its width and height.
pub(crate) fn turned(degrees: f64) -> bool {
    (degrees.rem_euclid(180.0) - 90.0).abs() < 1.0
}

/// 16:9, the shape of the pictures that previews are decoded into.
pub(crate) fn is_wide((width, height): (u32, u32)) -> bool {
    let (across, down) = (u64::from(width) * 9, u64::from(height) * 16);
    across.abs_diff(down) * 100 < down
}

/// Video encoders want even numbers.
fn even(value: f64) -> u32 {
    ((value / 2.0).round() as u32 * 2).max(2)
}

fn whole((width, height): (u32, u32)) -> Area {
    Area {
        x: 0,
        y: 0,
        width,
        height,
    }
}

/// The short side never exceeds that of the source, however the shape is cut out of it.
pub(crate) fn layout(source: (u32, u32), framing: Option<Framing>, cap: Option<u32>) -> Layout {
    let (width, height) = (source.0.max(1), source.1.max(1));
    let short = width.min(height);
    let wanted = cap.unwrap_or(short).min(short);
    let Some(framing) = framing else {
        let size = if wanted == short {
            (width, height)
        } else {
            let scale = f64::from(wanted) / f64::from(short);
            (
                even(f64::from(width) * scale),
                even(f64::from(height) * scale),
            )
        };
        return Layout {
            source: (width, height),
            size,
            from: whole((width, height)),
            to: whole(size),
            soft: None,
        };
    };
    let short = even(f64::from(wanted));
    let long = even(f64::from(short) * 16.0 / 9.0);
    let size = match framing.aspect {
        Aspect::Tall => (short, long),
        Aspect::Square => (short, short),
        Aspect::Wide => (long, short),
    };
    let across = f64::from(size.0) / f64::from(width);
    let down = f64::from(size.1) / f64::from(height);
    // The part that fills the shape when scaled by this much, in the middle or where chosen.
    let filling = |scale: f64, x: u16, y: u16| {
        let seen = (
            even(f64::from(size.0) / scale).min(width),
            even(f64::from(size.1) / scale).min(height),
        );
        let place = |spare: u32, part: u16| (spare * u32::from(part) / 10_000) & !1;
        Area {
            x: place(width - seen.0, x),
            y: place(height - seen.1, y),
            width: seen.0,
            height: seen.1,
        }
    };
    let soft = (framing.fit && framing.blur).then(|| {
        let shrink = SOFT / f64::from(size.0.min(size.1));
        let few = (
            even(f64::from(size.0) * shrink),
            even(f64::from(size.1) * shrink),
        );
        (filling(across.max(down), MIDDLE, MIDDLE), few)
    });
    let (from, to) = if framing.fit {
        let scale = across.min(down);
        let shown = (
            even(f64::from(width) * scale).min(size.0),
            even(f64::from(height) * scale).min(size.1),
        );
        let to = Area {
            x: (size.0 - shown.0) / 4 * 2,
            y: (size.1 - shown.1) / 4 * 2,
            width: shown.0,
            height: shown.1,
        };
        (whole((width, height)), to)
    } else {
        let scale = across.max(down) * f64::from(framing.zoom) / 100.0;
        let from = filling(scale, framing.x, framing.y);
        (from, whole(size))
    };
    Layout {
        source: (width, height),
        size,
        from,
        to,
        soft,
    }
}

impl Layout {
    /// The FFmpeg filter that makes this out of the source.
    pub fn filter(&self) -> String {
        let Self { size, from, to, .. } = self;
        let cut = |area: &Area| {
            let Area {
                x,
                y,
                width,
                height,
            } = area;
            format!("crop={width}:{height}:{x}:{y}")
        };
        let picture = format!("{},scale={}:{}", cut(from), to.width, to.height);
        match self.soft {
            None => format!(
                "{picture},pad={}:{}:{}:{},setsar=1",
                size.0, size.1, to.x, to.y
            ),
            // The window shrinks and stretches the same way.
            Some((area, few)) => format!(
                "split[whole][again];[whole]{},scale={}:{}:flags=area,format=rgb24,colorchannelmixer=rr={DIM}:gg={DIM}:bb={DIM},scale={}:{}:flags=bilinear[back];[again]{picture}[front];[back][front]overlay={}:{},setsar=1",
                cut(&area),
                few.0,
                few.1,
                size.0,
                size.1,
                to.x,
                to.y
            ),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const HD: (u32, u32) = (1920, 1080);

    fn area(x: u32, y: u32, width: u32, height: u32) -> Area {
        Area {
            x,
            y,
            width,
            height,
        }
    }

    #[test]
    fn filling_keeps_the_chosen_part_of_the_picture() {
        let tall = Framing::new(Aspect::Tall);
        let middle = layout(HD, Some(tall), None);
        assert_eq!(middle.size, (1080, 1920));
        assert_eq!(middle.from, area(656, 0, 608, 1080));
        assert_eq!(middle.to, area(0, 0, 1080, 1920));
        let left = layout(HD, Some(Framing { x: 0, ..tall }), None);
        assert_eq!(left.from.x, 0);
        let right = layout(HD, Some(Framing { x: 10_000, ..tall }), None);
        assert_eq!(right.from.x + right.from.width, 1920);
        let close = layout(HD, Some(Framing { zoom: 200, ..tall }), None);
        assert_eq!(close.from, area(808, 270, 304, 540));
        let square = layout(HD, Some(Framing::new(Aspect::Square)), None);
        assert_eq!(
            (square.size, square.from),
            ((1080, 1080), area(420, 0, 1080, 1080))
        );
        // A tall video in a wide shape loses its top and bottom.
        let wide = layout((1080, 1920), Some(Framing::new(Aspect::Wide)), None);
        assert_eq!(
            (wide.size, wide.from),
            ((1920, 1080), area(0, 656, 1080, 608))
        );
    }

    #[test]
    fn fitting_shows_all_of_the_picture_between_black_bars() {
        let framing = Framing {
            fit: true,
            zoom: 250,
            x: 0,
            ..Framing::new(Aspect::Tall)
        };
        let fit = layout(HD, Some(framing), None);
        assert_eq!(fit.from, area(0, 0, 1920, 1080));
        assert_eq!(fit.to, area(0, 656, 1080, 608));
    }

    #[test]
    fn sizes_are_never_larger_than_the_video_has() {
        assert_eq!(layout(HD, None, None).size, HD);
        assert_eq!(layout(HD, None, Some(720)).size, (1280, 720));
        assert_eq!(layout((1280, 720), None, Some(1080)).size, (1280, 720));
        let tall = Some(Framing::new(Aspect::Tall));
        assert_eq!(layout(HD, tall, Some(720)).size, (720, 1280));
        assert_eq!(layout((1280, 720), tall, Some(1080)).size, (720, 1280));
        // Odd sizes stay as they are while nothing is changed.
        assert_eq!(layout((321, 181), None, None).size, (321, 181));
    }
}
