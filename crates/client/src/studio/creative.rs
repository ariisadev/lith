use serde::{Deserialize, Serialize};
use std::fs;
use std::path::{Path, PathBuf};

const MAX_OVERLAYS: usize = 16;
const MAX_TEXT_BYTES: usize = 4096;
const MAX_CREATIVE_FILE_BYTES: u64 = 512 * 1024 * 1024;
const NORMALIZED: u16 = 10_000;
/// The window draws text in this font, so exported text looks the same everywhere.
const FONT: &[u8] = include_bytes!("../../assets/fonts/Rubik-Regular.ttf");
const FONT_FILE: &str = "creative-font.ttf";
/// Where the window puts the first baseline and how far apart it puts lines, in font sizes.
/// Rubik's own lines are 1.185 high, of which 0.935 lie above the baseline.
const LINE: f64 = 1.3;
const BASELINE: f64 = (LINE - 1.185) / 2.0 + 0.935;

#[derive(Debug, Clone, Default, Serialize, Deserialize, PartialEq, Eq)]
pub(crate) struct Creative {
    #[serde(default)]
    pub overlays: Vec<Overlay>,
    #[serde(default)]
    pub background_audio: Option<BackgroundAudio>,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub(crate) enum Overlay {
    Image(ImageOverlay),
    Text(TextOverlay),
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub(crate) struct ImageOverlay {
    pub path: PathBuf,
    pub start_ns: u64,
    pub end_ns: u64,
    pub x: u16,
    pub y: u16,
    pub width: u16,
    pub opacity: u8,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub(crate) struct TextOverlay {
    pub text: String,
    pub start_ns: u64,
    pub end_ns: u64,
    pub x: u16,
    pub y: u16,
    pub font_size: u16,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub(crate) struct BackgroundAudio {
    pub path: PathBuf,
    pub position_ns: u64,
    pub source_in_ns: u64,
    pub source_out_ns: u64,
    pub fade_in_ns: u64,
    pub fade_out_ns: u64,
}

/// A saved external reference, not a lane index (several overlays may use the same picture).
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub(crate) enum Source {
    Picture(PathBuf),
    Music(PathBuf),
}

impl Source {
    pub fn path(&self) -> &Path {
        match self {
            Self::Picture(path) | Self::Music(path) => path,
        }
    }

    /// Check only this file: other sources can still be offline during recovery.
    pub fn checked_file(path: &Path) -> Result<PathBuf, String> {
        let path = canonical_media_path(path)?;
        validate_canonical_media_path(&path)?;
        Ok(path)
    }
}

impl Creative {
    pub fn sources(&self) -> impl Iterator<Item = Source> + '_ {
        self.overlays
            .iter()
            .filter_map(|overlay| match overlay {
                Overlay::Image(image) => Some(Source::Picture(image.path.clone())),
                Overlay::Text(_) => None,
            })
            .chain(
                self.background_audio
                    .iter()
                    .map(|audio| Source::Music(audio.path.clone())),
            )
    }

    /// A relink is one path-only edit. Never recreate the layer or shorten its existing trim.
    pub fn relink(
        &mut self,
        old: &Source,
        new: PathBuf,
        duration: Option<u64>,
    ) -> Result<(), String> {
        match old {
            Source::Picture(path) => {
                let mut found = false;
                for layer in &mut self.overlays {
                    if let Overlay::Image(image) = layer
                        && image.path == *path
                    {
                        image.path = new.clone();
                        found = true;
                    }
                }
                if !found {
                    return Err("That picture is no longer in this edit.".into());
                }
            }
            Source::Music(path) => {
                let audio = self
                    .background_audio
                    .as_mut()
                    .filter(|audio| audio.path == *path)
                    .ok_or("That music is no longer in this edit.")?;
                if duration.is_none_or(|length| length < audio.source_out_ns) {
                    return Err(
                        "That music is too short for the saved trim. Choose a longer file.".into(),
                    );
                }
                audio.path = new;
            }
        }
        Ok(())
    }

    pub(crate) fn validate(&self, timeline_duration_ns: u64) -> Result<(), String> {
        if self.overlays.len() > MAX_OVERLAYS {
            return Err(format!("Creative overlays are limited to {MAX_OVERLAYS}"));
        }
        for overlay in &self.overlays {
            match overlay {
                Overlay::Image(image) => {
                    validate_interval(image.start_ns, image.end_ns, timeline_duration_ns)?;
                    if image.x > NORMALIZED
                        || image.y > NORMALIZED
                        || !(1..=NORMALIZED).contains(&image.width)
                        || image.opacity > 100
                    {
                        return Err(
                            "Image overlay position, width, or opacity is out of range".into()
                        );
                    }
                }
                Overlay::Text(text) => {
                    validate_interval(text.start_ns, text.end_ns, timeline_duration_ns)?;
                    if text.text.trim().is_empty()
                        || text.text.len() > MAX_TEXT_BYTES
                        || text.x > NORMALIZED
                        || text.y > NORMALIZED
                        || !(1..=512).contains(&text.font_size)
                    {
                        return Err(
                            "Text overlay content, position, or size is out of range".into()
                        );
                    }
                }
            }
        }
        if let Some(audio) = &self.background_audio {
            let source_duration = audio
                .source_out_ns
                .checked_sub(audio.source_in_ns)
                .filter(|duration| *duration > 0)
                .ok_or("Background audio trim must have positive duration")?;
            let end = audio
                .position_ns
                .checked_add(source_duration)
                .ok_or("Background audio position overflows")?;
            if end > timeline_duration_ns
                || audio.fade_in_ns > source_duration
                || audio.fade_out_ns > source_duration
                || audio.fade_in_ns.saturating_add(audio.fade_out_ns) > source_duration
            {
                return Err("Background audio timing or fades exceed the timeline clip".into());
            }
        }
        Ok(())
    }

    /// Shorten or move whatever no longer fits a timeline of this length.
    pub(crate) fn fit(&mut self, duration_ns: u64) {
        for overlay in &mut self.overlays {
            let (start, end) = match overlay {
                Overlay::Image(image) => (&mut image.start_ns, &mut image.end_ns),
                Overlay::Text(text) => (&mut text.start_ns, &mut text.end_ns),
            };
            if *end > duration_ns {
                let length = end.saturating_sub(*start);
                *end = duration_ns;
                if *start >= duration_ns {
                    *start = duration_ns.saturating_sub(length);
                }
            }
        }
        if let Some(audio) = &mut self.background_audio {
            if audio.position_ns >= duration_ns {
                audio.position_ns = 0;
            }
            let length = (audio.source_out_ns.saturating_sub(audio.source_in_ns))
                .min(duration_ns - audio.position_ns);
            audio.source_out_ns = audio.source_in_ns + length;
            if audio.fade_in_ns.saturating_add(audio.fade_out_ns) > length {
                audio.fade_in_ns = audio.fade_in_ns.min(length / 2);
                audio.fade_out_ns = audio.fade_out_ns.min(length / 2);
            }
        }
    }

    pub(crate) fn validate_assets(&self) -> Result<(), String> {
        for path in self.image_paths()? {
            validate_canonical_media_path(&path)?;
        }
        if let Some(path) = self.background_audio_path()? {
            validate_canonical_media_path(&path)?;
        }
        Ok(())
    }

    pub(crate) fn image_paths(&self) -> Result<Vec<PathBuf>, String> {
        self.overlays
            .iter()
            .filter_map(|overlay| match overlay {
                Overlay::Image(image) => Some(&image.path),
                Overlay::Text(_) => None,
            })
            .map(|path| canonical_media_path(path))
            .collect()
    }

    pub(crate) fn background_audio_path(&self) -> Result<Option<PathBuf>, String> {
        self.background_audio
            .as_ref()
            .map(|audio| canonical_media_path(&audio.path))
            .transpose()
    }

    pub(crate) fn write_text_files(&self, scratch: &Path) -> Result<Vec<String>, String> {
        let mut files = Vec::new();
        for (index, overlay) in self.overlays.iter().enumerate() {
            if let Overlay::Text(text) = overlay {
                // Some FFmpeg versions draw a line break as a box, so each line is a text of its own.
                for (line, words) in text.text.lines().enumerate() {
                    let filename = format!("creative-text-{index}-{line}.txt");
                    fs::write(scratch.join(&filename), words).map_err(|error| error.to_string())?;
                    files.push(filename);
                }
            }
        }
        if !files.is_empty() {
            fs::write(scratch.join(FONT_FILE), FONT).map_err(|error| error.to_string())?;
        }
        Ok(files)
    }

    pub(crate) fn video_filters(
        &self,
        input_video: &str,
        first_image_input: usize,
    ) -> (Vec<String>, String) {
        let mut filters = Vec::new();
        let mut video = input_video.to_owned();
        let mut image_input = first_image_input;
        for (index, overlay) in self.overlays.iter().enumerate() {
            let next = format!("creativev{index}");
            match overlay {
                Overlay::Image(image) => {
                    let scaled = format!("creativeimg{index}");
                    let base = format!("creativebase{index}");
                    let alpha = format!("creativealpha{index}");
                    filters.push(format!(
                        "[{image_input}:v:0][{video}]scale2ref=w=main_w*{}:h=-1[{scaled}][{base}]",
                        f64::from(image.width) / f64::from(NORMALIZED),
                    ));
                    filters.push(format!(
                        "[{scaled}]format=rgba,colorchannelmixer=aa={}[{alpha}]",
                        f64::from(image.opacity) / 100.0,
                    ));
                    filters.push(format!(
                        "[{base}][{alpha}]overlay=x=main_w*{}:y=main_h*{}:enable='between(t,{:.9},{:.9})'[{next}]",
                        f64::from(image.x) / f64::from(NORMALIZED),
                        f64::from(image.y) / f64::from(NORMALIZED),
                        image.start_ns as f64 / 1e9,
                        image.end_ns as f64 / 1e9,
                    ));
                    image_input += 1;
                }
                Overlay::Text(text) => {
                    let size = f64::from(text.font_size);
                    let lines = text.text.lines().enumerate();
                    let drawn = lines.filter(|(_, words)| !words.trim().is_empty());
                    let drawn: Vec<_> = drawn
                        .map(|(line, _)| {
                            format!(
                                "drawtext=textfile=creative-text-{index}-{line}.txt:expansion=none:fontfile={FONT_FILE}:x=w*{}:y=h*{}+{:.3}-max_glyph_a:fontsize={}:fontcolor=white:enable='between(t,{:.9},{:.9})'",
                                f64::from(text.x) / f64::from(NORMALIZED),
                                f64::from(text.y) / f64::from(NORMALIZED),
                                (BASELINE + LINE * line as f64) * size,
                                text.font_size,
                                text.start_ns as f64 / 1e9,
                                text.end_ns as f64 / 1e9,
                            )
                        })
                        .collect();
                    filters.push(format!("[{video}]{}[{next}]", drawn.join(",")));
                }
            }
            video = next;
        }
        (filters, video)
    }

    pub(crate) fn background_audio_filter(&self, input_index: usize) -> Option<String> {
        let audio = self.background_audio.as_ref()?;
        let duration = audio.source_out_ns - audio.source_in_ns;
        let mut filters = format!(
            "[{input_index}:a:0]atrim=start={:.9}:end={:.9},asetpts=PTS-STARTPTS",
            audio.source_in_ns as f64 / 1e9,
            audio.source_out_ns as f64 / 1e9,
        );
        if audio.fade_in_ns > 0 {
            filters.push_str(&format!(
                ",afade=t=in:st=0:d={:.9}",
                audio.fade_in_ns as f64 / 1e9
            ));
        }
        if audio.fade_out_ns > 0 {
            filters.push_str(&format!(
                ",afade=t=out:st={:.9}:d={:.9}",
                (duration - audio.fade_out_ns) as f64 / 1e9,
                audio.fade_out_ns as f64 / 1e9,
            ));
        }
        let delay_ms = audio.position_ns.div_ceil(1_000_000);
        filters.push_str(&format!(",adelay={delay_ms}:all=1[creativebg]"));
        Some(filters)
    }
}

fn validate_interval(start_ns: u64, end_ns: u64, timeline_duration_ns: u64) -> Result<(), String> {
    if start_ns >= end_ns || end_ns > timeline_duration_ns {
        return Err("Creative overlay timing must be inside the timeline".into());
    }
    Ok(())
}

fn validate_canonical_media_path(path: &Path) -> Result<(), String> {
    let metadata = fs::metadata(path).map_err(|error| error.to_string())?;
    if metadata.len() > MAX_CREATIVE_FILE_BYTES {
        return Err("Creative media files are limited to 512 MiB".into());
    }
    Ok(())
}

fn canonical_media_path(path: &Path) -> Result<PathBuf, String> {
    let canonical = fs::canonicalize(path).map_err(|error| error.to_string())?;
    if !fs::metadata(&canonical)
        .map_err(|error| error.to_string())?
        .is_file()
    {
        return Err("Creative media path must be a file".into());
    }
    Ok(canonical)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::time::{SystemTime, UNIX_EPOCH};

    fn temp_dir() -> PathBuf {
        let nonce = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap()
            .as_nanos();
        let path =
            std::env::temp_dir().join(format!("lith-creative-{}-{nonce}", std::process::id()));
        fs::create_dir(&path).unwrap();
        path
    }

    #[test]
    fn old_projects_default_to_no_creative_edits() {
        let creative: Creative = toml::from_str("").unwrap();
        assert_eq!(creative, Creative::default());
    }

    #[test]
    fn validates_timing_and_bounded_values() {
        let scratch = temp_dir();
        let image = scratch.join("image.png");
        fs::write(&image, b"synthetic").unwrap();
        let mut creative = Creative {
            overlays: vec![Overlay::Image(ImageOverlay {
                path: image,
                start_ns: 10,
                end_ns: 50,
                x: 100,
                y: 200,
                width: 3_000,
                opacity: 60,
            })],
            background_audio: Some(BackgroundAudio {
                path: scratch.join("tone.wav"),
                position_ns: 20,
                source_in_ns: 5,
                source_out_ns: 55,
                fade_in_ns: 5,
                fade_out_ns: 5,
            }),
        };
        fs::write(scratch.join("tone.wav"), b"synthetic").unwrap();
        assert!(creative.validate(100).is_ok());
        creative.overlays[0] = match creative.overlays[0].clone() {
            Overlay::Image(mut image) => {
                image.end_ns = 101;
                Overlay::Image(image)
            }
            Overlay::Text(_) => unreachable!(),
        };
        assert!(creative.validate(100).is_err());
        fs::remove_dir_all(scratch).unwrap();
    }

    #[test]
    fn text_is_staged_as_literal_data_under_private_scratch() {
        let scratch = temp_dir();
        let creative = Creative {
            overlays: vec![Overlay::Text(TextOverlay {
                text: "literal: %{metadata:title}".into(),
                start_ns: 0,
                end_ns: 1,
                x: 100,
                y: 200,
                font_size: 40,
            })],
            background_audio: None,
        };
        let files = creative.write_text_files(&scratch).unwrap();
        assert_eq!(files, ["creative-text-0-0.txt"]);
        let Overlay::Text(text) = &creative.overlays[0] else {
            unreachable!()
        };
        assert_eq!(
            fs::read_to_string(scratch.join(&files[0])).unwrap(),
            text.text
        );
        fs::remove_dir_all(scratch).unwrap();
    }

    #[test]
    fn graph_uses_staged_text_and_adds_trimmed_fades() {
        let creative = Creative {
            overlays: vec![Overlay::Text(TextOverlay {
                text: "hello".into(),
                start_ns: 1_000_000_000,
                end_ns: 3_000_000_000,
                x: 1_000,
                y: 2_000,
                font_size: 40,
            })],
            background_audio: Some(BackgroundAudio {
                path: PathBuf::from("audio.wav"),
                position_ns: 500_000_000,
                source_in_ns: 2_000_000_000,
                source_out_ns: 8_000_000_000,
                fade_in_ns: 500_000_000,
                fade_out_ns: 1_000_000_000,
            }),
        };
        let (filters, output) = creative.video_filters("vout", 3);
        assert_eq!(output, "creativev0");
        assert!(filters[0].contains("textfile=creative-text-0-0.txt:expansion=none"));
        assert!(filters[0].contains("between(t,1.000000000,3.000000000)"));
        assert_eq!(
            creative.background_audio_filter(4).unwrap(),
            "[4:a:0]atrim=start=2.000000000:end=8.000000000,asetpts=PTS-STARTPTS,afade=t=in:st=0:d=0.500000000,afade=t=out:st=5.000000000:d=1.000000000,adelay=500:all=1[creativebg]"
        );
    }
}
