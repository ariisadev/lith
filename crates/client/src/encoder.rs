pub(crate) mod adapters;
pub(crate) mod session;

use std::collections::HashMap;
use std::fs;
use std::io;
use std::process::Stdio;
use std::sync::{Mutex, PoisonError};
use std::time::{Duration, Instant};

fn ffmpeg_probe(args: &[&str]) -> io::Result<bool> {
    let mut child = crate::platform::tool("ffmpeg")
        .args(args)
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .spawn()
        .map_err(|error| crate::platform::media_spawn_error("ffmpeg", error))?;
    let start = Instant::now();
    loop {
        match child.try_wait() {
            Ok(Some(status)) => return Ok(status.success()),
            Err(_) => {
                let _ = child.kill();
                let _ = child.wait();
                return Ok(false);
            }
            Ok(None) if start.elapsed() < Duration::from_secs(3) => {
                std::thread::sleep(Duration::from_millis(20))
            }
            Ok(None) => {
                let _ = child.kill();
                let _ = child.wait();
                return Ok(false);
            }
        }
    }
}

/// Whether a command of FFmpeg works. Remembered, because a new encoder run has to start at once.
/// A failure is tried again: a graphics card can be busy.
fn works(args: Vec<String>) -> io::Result<bool> {
    static KNOWN: Mutex<Option<HashMap<Vec<String>, ()>>> = Mutex::new(None);
    let known = || KNOWN.lock().unwrap_or_else(PoisonError::into_inner);
    if known()
        .as_ref()
        .is_some_and(|known| known.contains_key(&args))
    {
        return Ok(true);
    }
    let result = ffmpeg_probe(&args.iter().map(String::as_str).collect::<Vec<_>>())?;
    if result {
        known().get_or_insert_default().insert(args, ());
    }
    Ok(result)
}

/// Graphics cards encode H.264 only up to this many pixels on each side.
const LARGEST: u32 = 4096;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Codec {
    H264,
    /// If it is asked for, and for screens that are too large for H.264 on a graphics card.
    Hevc,
}

/// One way to encode. The names are also what the settings store.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Family {
    pub name: &'static str,
    /// Nobody has recorded with it on a real card yet, so it is only used when it is chosen.
    pub experimental: bool,
    h264: &'static [&'static str],
}

const SOFTWARE: Family = Family {
    name: "Software",
    experimental: false,
    h264: &["-c:v", "libx264", "-preset", "veryfast"],
};
/// Needs a device in front, see `devices`.
const VAAPI: Family = Family {
    name: "VAAPI",
    experimental: false,
    h264: &["-vf", "format=nv12,hwupload", "-c:v", "h264_vaapi"],
};
const NVENC: Family = Family {
    name: "NVENC",
    experimental: false,
    h264: &["-c:v", "h264_nvenc"],
};
// Each piece of a replay has to be readable by itself. These two write what a decoder needs only
// at the very start, so it is repeated.
const AMF: Family = Family {
    name: "AMF",
    experimental: true,
    h264: &[
        "-c:v",
        "h264_amf",
        "-usage",
        "transcoding",
        "-forced_idr",
        "1",
        "-bsf:v",
        "dump_extra=freq=keyframe",
    ],
};
const QUICK_SYNC: Family = Family {
    name: "QSV",
    experimental: true,
    h264: &[
        "-c:v",
        "h264_qsv",
        "-forced_idr",
        "1",
        "-bsf:v",
        "dump_extra=freq=keyframe",
    ],
};

/// Everything that can exist on this system, best first.
pub const FAMILIES: &[Family] = if cfg!(windows) {
    &[NVENC, AMF, QUICK_SYNC, SOFTWARE]
} else {
    &[VAAPI, NVENC, SOFTWARE]
};

impl Family {
    /// The graphics devices to try it on. Most encoders find theirs without being told.
    fn devices(&self) -> Vec<Vec<String>> {
        if *self != VAAPI {
            return vec![Vec::new()];
        }
        let mut nodes: Vec<_> = fs::read_dir("/dev/dri")
            .into_iter()
            .flatten()
            .filter_map(|entry| Some(entry.ok()?.path()))
            .filter(|path| {
                path.file_name()
                    .is_some_and(|name| name.to_string_lossy().starts_with("renderD"))
            })
            .map(|path| path.to_string_lossy().into_owned())
            .collect();
        nodes.sort();
        nodes
            .into_iter()
            .map(|node| vec!["-vaapi_device".to_owned(), node])
            .collect()
    }

    /// The arguments for the first device that encodes H.264, if there is one.
    pub fn find(&self) -> io::Result<Option<Vec<String>>> {
        for mut args in self.devices() {
            args.extend(self.h264.iter().map(|arg| (*arg).to_owned()));
            if encodes(&args, (256, 256))? {
                return Ok(Some(args));
            }
        }
        Ok(None)
    }
}

/// Whether an encoder takes pictures of this size.
fn encodes(encoder: &[String], (width, height): (u32, u32)) -> io::Result<bool> {
    let picture = format!("color=s={width}x{height}:r=30");
    // Some encoders give nothing back until they have a few pictures.
    let mut args: Vec<String> = ["-hide_banner", "-loglevel", "error", "-f", "lavfi", "-i"]
        .into_iter()
        .chain([picture.as_str(), "-frames:v", "8"])
        .map(str::to_owned)
        .collect();
    args.extend(encoder.iter().cloned());
    args.extend(["-f", "null", "-"].map(str::to_owned));
    works(args)
}

/// The same graphics card, but for HEVC.
fn hevc(encoder: &[String]) -> Vec<String> {
    encoder
        .iter()
        .map(|arg| arg.replace("h264_", "hevc_"))
        .collect()
}

/// The settings for an encoder that work on this PC, and whether each can do HEVC as well. Starts
/// FFmpeg several times, so ask once and not while drawing.
pub fn able() -> Vec<(&'static str, bool)> {
    std::iter::once("Auto")
        .chain(FAMILIES.iter().map(|family| family.name))
        .filter_map(|name| {
            let (found, args) = detect(name).ok()?;
            // Not a small picture: AMD cards start at 384 pixels for HEVC.
            let hevc = found != "Software" && encodes(&hevc(&args), (1280, 720)).unwrap_or(false);
            Some((name, hevc))
        })
        .collect()
}

/// The encoder for a setting: its name and its arguments for H.264.
pub fn detect(mode: &str) -> io::Result<(String, Vec<String>)> {
    let chosen = |family: &&Family| match mode {
        "Auto" => !family.experimental,
        "Hardware" => !family.experimental && **family != SOFTWARE,
        name => family.name == name,
    };
    for family in FAMILIES.iter().filter(chosen) {
        if let Some(args) = family.find()? {
            return Ok((family.name.into(), args));
        }
    }
    Err(io::Error::new(
        io::ErrorKind::NotFound,
        match mode {
            "Auto" => "No usable H.264 encoder was found",
            "Software" => "The libx264 encoder is not available",
            _ => {
                "The chosen graphics card encoder does not work on this PC. Choose Automatic instead"
            }
        },
    ))
}

/// How one recording is encoded. Pieces can only be joined if codec and size are the same.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Plan {
    pub codec: Codec,
    pub width: u32,
    pub height: u32,
    pub args: Vec<String>,
}

impl Plan {
    /// Choose for a picture of this size. With `fit` it is made smaller if nothing takes it as it
    /// is: a processor could, but not fast enough. `codec` is the setting. HEVC is for graphics
    /// cards only, because on a processor it would take what the game needs.
    pub fn new(encoder: &[String], size: (u32, u32), fit: bool, codec: &str) -> Self {
        Self::choose(encoder, size, fit, codec, |args, size| {
            encodes(args, size).unwrap_or(false)
        })
    }

    fn choose(
        encoder: &[String],
        (width, height): (u32, u32),
        fit: bool,
        codec: &str,
        encodes: impl Fn(&[String], (u32, u32)) -> bool,
    ) -> Self {
        // Encoders want even sizes.
        let even = |side: u32| (side / 2 * 2).max(2);
        let plan = |codec, encoder: &[String], width, height| Self {
            codec,
            width,
            height,
            args: capture_video_args(encoder, (width, height)),
        };
        let (width, height) = (even(width), even(height));
        let longest = width.max(height);
        let card = !encoder.iter().any(|arg| arg == "libx264");
        let hevc = || {
            let hevc = hevc(encoder);
            (card && encodes(&hevc, (width, height)))
                .then(|| plan(Codec::Hevc, &hevc, width, height))
        };
        if codec == "HEVC"
            && let Some(plan) = hevc()
        {
            return plan;
        }
        if !fit || longest <= LARGEST {
            return plan(Codec::H264, encoder, width, height);
        }
        if card && encodes(encoder, (width, height)) {
            return plan(Codec::H264, encoder, width, height);
        }
        if codec == "Auto"
            && let Some(plan) = hevc()
        {
            return plan;
        }
        let fitted =
            |side: u32| even((u64::from(side) * u64::from(LARGEST) / u64::from(longest)) as u32);
        plan(Codec::H264, encoder, fitted(width), fitted(height))
    }

    pub fn joins(&self, other: &Self) -> bool {
        (self.codec, self.width, self.height) == (other.codec, other.width, other.height)
    }
}

/// Video arguments for RGB screen frames, converted to BT.709 because players read HD that way.
/// VAAPI converts on the GPU when the driver can; doing it in software costs most of a core.
fn capture_video_args(encoder: &[String], (width, height): (u32, u32)) -> Vec<String> {
    let colour = "out_color_matrix=bt709:out_range=tv";
    let gpu =
        |width, height| format!("hwupload,scale_vaapi=w={width}:h={height}:format=nv12:{colour}");
    let device = encoder
        .iter()
        .position(|arg| arg == "-vaapi_device")
        .and_then(|index| encoder.get(index + 1));
    let mut args = match device {
        // What the driver can convert does not depend on the size.
        Some(device) if converts_on_gpu(device, &gpu(256, 256)) => encoder
            .iter()
            .map(|arg| match arg.as_str() {
                "format=nv12,hwupload" => gpu(width, height),
                _ => arg.clone(),
            })
            .collect(),
        _ => configure_video_args(encoder, Some(&format!("scale={width}:{height}:{colour}"))),
    };
    for (option, value) in [
        ("-colorspace", "bt709"),
        ("-color_primaries", "bt709"),
        ("-color_trc", "bt709"),
        ("-color_range", "tv"),
    ] {
        args.extend([option.to_owned(), value.to_owned()]);
    }
    args
}

fn converts_on_gpu(device: &str, filter: &str) -> bool {
    // Every capture format must upload, since the format is negotiated later.
    ["bgr0", "bgra", "rgb0", "rgba"].iter().all(|format| {
        let picture = format!("color=s=256x256:r=1,format={format}");
        let args = [
            "-hide_banner",
            "-loglevel",
            "error",
            "-vaapi_device",
            device,
            "-f",
            "lavfi",
            "-i",
            &picture,
            "-frames:v",
            "1",
            "-vf",
            filter,
            "-c:v",
            "h264_vaapi",
            "-f",
            "null",
            "-",
        ];
        works(args.map(str::to_owned).to_vec()).unwrap_or(false)
    })
}

pub fn configure_video_args(encoder_args: &[String], filter: Option<&str>) -> Vec<String> {
    let mut args = encoder_args.to_vec();
    if let Some(filter) = filter {
        if let Some(index) = args.iter().position(|arg| arg == "-vf") {
            args[index + 1] = format!("{filter},{}", args[index + 1]);
        } else {
            args.extend(["-vf".to_owned(), filter.to_owned()]);
        }
    }
    let uses = |encoder: &str| args.iter().any(|arg| arg.ends_with(encoder));
    if !uses("_vaapi") {
        // Quick Sync takes only this layout. For all others it makes no difference to the clip.
        let layout = if uses("_qsv") { "nv12" } else { "yuv420p" };
        args.extend(["-pix_fmt".to_owned(), layout.to_owned()]);
    }
    args
}

/// Every encoder of this system and what it can do, for `--check` and for support.
pub fn survey() -> Vec<String> {
    FAMILIES
        .iter()
        .map(|family| {
            let experimental = if family.experimental {
                " (experimental)"
            } else {
                ""
            };
            let found = match family.find() {
                Ok(Some(args)) => {
                    let largest = [(7680, 4320), (5120, 2880), (4096, 2304)]
                        .into_iter()
                        .map(|size| Plan::new(&args, size, true, "Auto"))
                        .find(|plan| plan.width > LARGEST);
                    match largest {
                        _ if *family == SOFTWARE => "works".to_owned(),
                        Some(plan) => format!(
                            "works, screens up to {}x{} with HEVC",
                            plan.width, plan.height
                        ),
                        None => format!("works, larger screens are fitted to {LARGEST} pixels"),
                    }
                }
                Ok(None) => "not on this PC".into(),
                Err(error) => error.to_string(),
            };
            format!("{}{experimental}: {found}", family.name)
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    type Card<'a> = &'a dyn Fn(&[String], (u32, u32)) -> bool;

    fn args(encoder: &str) -> Vec<String> {
        ["-c:v", encoder].map(str::to_owned).to_vec()
    }

    #[test]
    fn large_screens_use_what_the_card_can_do() {
        let card = |h264: u32, hevc: u32| {
            move |encoder: &[String], (width, height): (u32, u32)| {
                let limit = if encoder[1].starts_with("hevc") {
                    hevc
                } else {
                    h264
                };
                width.max(height) <= limit
            }
        };
        let plan = |encoder: &str, screen, fit, card: Card| {
            let plan = Plan::choose(&args(encoder), screen, fit, "Auto", card);
            assert!(
                plan.args
                    .iter()
                    .any(|arg| arg.contains(&format!("{}:{}", plan.width, plan.height)))
            );
            (plan.codec, plan.width, plan.height)
        };
        use Codec::{H264, Hevc};
        let (usual, old, both) = (card(4096, 8192), card(4096, 4096), card(8192, 8192));
        for (screen, fit, able, expected) in [
            // H.264 wherever it can be, because everything plays it.
            ((3840, 2160), true, &usual as Card, (H264, 3840, 2160)),
            ((4096, 2160), true, &usual, (H264, 4096, 2160)),
            ((5120, 1440), true, &usual, (Hevc, 5120, 1440)),
            ((7680, 4320), true, &usual, (Hevc, 7680, 4320)),
            ((5120, 1440), true, &both, (H264, 5120, 1440)),
            ((5120, 1440), true, &old, (H264, 4096, 1152)),
            ((2160, 5120), true, &old, (H264, 1728, 4096)),
            ((7680, 2), true, &old, (H264, 4096, 2)),
            ((1367, 769), true, &old, (H264, 1366, 768)),
        ] {
            assert_eq!(
                plan("h264_nvenc", screen, fit, able),
                expected,
                "{screen:?}"
            );
        }
        // Asked for by name.
        let wish = |encoder: &str, screen, codec: &str, card: Card| {
            let plan = Plan::choose(&args(encoder), screen, true, codec, card);
            (plan.codec, plan.width)
        };
        let none = card(4096, 0);
        for (encoder, screen, codec, able, expected) in [
            (
                "h264_nvenc",
                (1920, 1080),
                "HEVC",
                &usual as Card,
                (Hevc, 1920),
            ),
            ("h264_nvenc", (1920, 1080), "HEVC", &none, (H264, 1920)),
            ("h264_nvenc", (5120, 1440), "HEVC", &both, (Hevc, 5120)),
            ("h264_nvenc", (5120, 1440), "H264", &usual, (H264, 4096)),
            ("h264_nvenc", (5120, 1440), "H264", &both, (H264, 5120)),
            ("libx264", (1920, 1080), "HEVC", &usual, (H264, 1920)),
        ] {
            assert_eq!(
                wish(encoder, screen, codec, able),
                expected,
                "{encoder} {screen:?} {codec}"
            );
        }
        // The processor takes any size. It is only spared that if it was not chosen.
        assert_eq!(
            plan("libx264", (5120, 1440), false, &usual),
            (H264, 5120, 1440)
        );
        assert_eq!(
            plan("libx264", (5120, 1440), true, &usual),
            (H264, 4096, 1152)
        );
    }

    #[test]
    fn untested_encoders_are_never_chosen_automatically() {
        assert!(FAMILIES.iter().any(|family| !family.experimental));
        for mode in ["Auto", "Hardware"] {
            if let Ok((name, _)) = detect(mode) {
                let family = FAMILIES.iter().find(|family| family.name == name).unwrap();
                assert!(!family.experimental, "{mode} chose {name}");
            }
        }
        assert!(detect("Software").is_ok());
        assert!(detect("Nothing").is_err());
        let quick_sync = configure_video_args(&args("h264_qsv"), None);
        assert!(quick_sync.ends_with(&["-pix_fmt".into(), "nv12".into()]));
    }
}
