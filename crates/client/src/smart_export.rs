use std::fs;
use std::path::{Path, PathBuf};
use std::time::{Duration, SystemTime, UNIX_EPOCH};
use tokio::process::Command;

const ATTEMPTS: u32 = 3;
const AUDIO_BPS: f64 = 96_000.0;
const MIN_VIDEO_BPS: f64 = 32_000.0;

pub fn target_bytes(value: &str) -> Result<u64, String> {
    let mb: f64 = value
        .trim()
        .parse()
        .map_err(|_| "Enter a target size in MB")?;
    if !(0.01..=10_000.0).contains(&mb) {
        return Err("Target size must be between 0.01 and 10000 MB".into());
    }
    Ok((mb * 1_000_000.0).floor() as u64)
}

fn probe(path: &Path) -> Result<(f64, usize, bool), String> {
    let mut command = Command::new("ffprobe");
    command
        .args([
            "-v",
            "error",
            "-protocol_whitelist",
            "file",
            "-f",
            "mov",
            "-show_entries",
            "format=duration:stream=codec_type,codec_name",
            "-of",
            "default=nw=1",
        ])
        .arg(path);
    let output = crate::platform::media_output(&mut command, Duration::from_secs(10))
        .map_err(|e| format!("Could not launch ffprobe: {e}"))?;
    let info = String::from_utf8_lossy(&output.stdout);
    let duration = info
        .lines()
        .find_map(|line| line.strip_prefix("duration=")?.parse::<f64>().ok());
    let duration = duration
        .filter(|&d| d.is_finite() && d > 0.0)
        .filter(|_| output.status.success() && info.lines().any(|s| s == "codec_type=video"))
        .ok_or("Could not read the MP4 video or its duration")?;
    Ok((
        duration,
        info.lines().filter(|s| *s == "codec_type=audio").count(),
        info.lines().any(|s| s == "codec_name=h264"),
    ))
}

pub fn compress(
    source: &Path,
    target: u64,
    mode: &str,
    preferred: &str,
    progress: impl Fn(&str, u32, u32),
) -> Result<(PathBuf, u64, String), String> {
    compress_with(
        source,
        target,
        || {
            let hardware = match (mode, preferred) {
                ("Software", _) => return None,
                ("Auto", mode @ ("VAAPI" | "NVENC")) => mode,
                ("Auto", "Software") => return None,
                _ => "Hardware",
            };
            crate::encoder::detect(hardware).ok()
        },
        progress,
    )
}

fn compress_with(
    source: &Path,
    target: u64,
    hardware: impl FnOnce() -> Option<(String, Vec<String>)>,
    progress: impl Fn(&str, u32, u32),
) -> Result<(PathBuf, u64, String), String> {
    let source = fs::canonicalize(source).map_err(|e| e.to_string())?;
    let folder = source.parent().ok_or("Clip has no containing folder")?;
    let stem = source.file_stem().ok_or("Clip has no filename")?;
    let (duration, audio_tracks, _) = probe(&source)?;
    // Reserve room for MP4 headers and sample tables before splitting the stream budget.
    let budget = target.saturating_sub((target / 20).max(8192)) as f64 * 8.0 / duration;
    let audio_bps = audio_tracks as f64 * AUDIO_BPS;
    let bitrate = (budget - audio_bps).min(100_000_000.0);
    if bitrate < MIN_VIDEO_BPS {
        return Err("Target is too small for this clip. Increase the target size.".into());
    }

    let nonce = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_err(|e| e.to_string())?
        .as_nanos();
    let scratch = folder.join(format!(".lith-compress-{}-{nonce}", std::process::id()));
    crate::platform::private_dir_builder()
        .create(&scratch)
        .map_err(|e| e.to_string())?;
    let output = scratch.join("clip.mp4");
    let result = (|| {
        let encode = |name: &str, args: &[String]| {
            encode_to_target(
                &source,
                &output,
                target,
                duration,
                audio_tracks,
                bitrate,
                (name, args),
                &progress,
            )
        };
        progress("Checking encoders", 0, 0);
        let (size, encoder) = match hardware()
            .map(|(name, args)| encode(&name, &args).map(|size| (size, name)))
        {
            Some(Ok(result)) => result,
            hardware_result => {
                let (name, args) = crate::encoder::detect("Software").map_err(|e| e.to_string())?;
                let name = if hardware_result.is_some() {
                    "Software fallback"
                } else {
                    &name
                };
                (encode(name, &args)?, name.to_owned())
            }
        };
        for suffix in 0..1000 {
            let mut name = stem.to_os_string();
            if suffix == 0 {
                name.push("-compressed.mp4");
            } else {
                name.push(format!("-compressed-{suffix}.mp4"));
            }
            let destination = folder.join(name);
            match crate::platform::publish(&output, &destination) {
                Ok(()) => return Ok((destination, size, encoder)),
                Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists => continue,
                Err(e) => return Err(e.to_string()),
            }
        }
        Err("No free filename for the compressed clip".into())
    })();
    let _ = fs::remove_dir_all(scratch);
    result
}

#[allow(clippy::too_many_arguments)]
fn encode_to_target(
    source: &Path,
    output: &Path,
    target: u64,
    duration: f64,
    audio_tracks: usize,
    mut bitrate: f64,
    (name, args): (&str, &[String]),
    progress: &impl Fn(&str, u32, u32),
) -> Result<u64, String> {
    for attempt in 1..=ATTEMPTS {
        progress(name, attempt, 0);
        let mut command = Command::new("ffmpeg");
        command
            .args([
                "-v",
                "error",
                "-nostdin",
                "-xerror",
                "-progress",
                "pipe:1",
                "-protocol_whitelist",
                "file",
                "-f",
                "mov",
                "-i",
            ])
            .arg(source)
            .args(["-map", "0:V:0", "-map", "0:a?"]);
        command.args(crate::encoder::configure_video_args(
            args,
            Some("pad=ceil(iw/2)*2:ceil(ih/2)*2"),
        ));
        command
            .args([
                "-b:v",
                &(bitrate as u64).to_string(),
                "-c:a",
                "aac",
                "-b:a",
                "96k",
                "-movflags",
                "+faststart",
                "-fs",
                &(target.saturating_add(131_072)).to_string(),
                "-y",
            ])
            .arg(output);
        let mut covered = 1.0;
        let status =
            crate::platform::media_progress(&mut command, Duration::from_secs(30 * 60), |line| {
                if let Some(us) = line
                    .strip_prefix("out_time_us=")
                    .and_then(|s| s.parse::<f64>().ok())
                {
                    covered = (us / 1_000_000.0 / duration).clamp(0.01, 1.0);
                    progress(name, attempt, (covered * 100.0).min(99.0) as u32);
                }
            })
            .map_err(|e| format!("FFmpeg compression failed: {e}"))?;
        if !status.success() {
            return Err(format!(
                "FFmpeg compression failed ({status}). Check the clip and available disk space."
            ));
        }
        let size = fs::metadata(output).map_err(|e| e.to_string())?.len();
        if size > target {
            // A size-limited attempt may have encoded only part of the clip.
            let ratio = target as f64 / size as f64 * covered;
            bitrate = (bitrate * ratio * 0.85).max(MIN_VIDEO_BPS);
            continue;
        }

        let (encoded_duration, encoded_audio, h264) = probe(output)?;
        if size == 0
            || !h264
            || (duration - encoded_duration).abs() > 0.25
            || audio_tracks != encoded_audio
        {
            return Err("Compressed clip failed duration or stream verification".into());
        }
        return Ok(size);
    }
    Err("Could not meet the target after three attempts. Increase the target size.".into())
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::cell::Cell;
    use std::process::Command;

    #[test]
    fn checks_target_size_input() {
        assert_eq!(target_bytes(" 1.25 ").unwrap(), 1_250_000);
        for invalid in ["NaN", "inf", "0", "-1", "10001", "xyz"] {
            assert!(target_bytes(invalid).is_err(), "{invalid}");
        }
    }

    #[test]
    fn compresses_mp4_without_overwriting_clips() {
        let nonce = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap()
            .as_nanos();
        let dir =
            std::env::temp_dir().join(format!("lith-smart-export-{}-{nonce}", std::process::id()));
        crate::platform::private_dir_builder().create(&dir).unwrap();
        struct Cleanup(PathBuf);
        impl Drop for Cleanup {
            fn drop(&mut self) {
                let _ = fs::remove_dir_all(&self.0);
            }
        }
        let _cleanup = Cleanup(dir.clone());
        let original = dir.join("test clip.mp4");
        let collision = dir.join("test clip-compressed.mp4");
        fs::write(&collision, b"existing clip").unwrap();
        assert!(
            Command::new("ffmpeg")
                .args([
                    "-v",
                    "error",
                    "-f",
                    "lavfi",
                    "-i",
                    "testsrc2=size=480x270:rate=30",
                    "-f",
                    "lavfi",
                    "-i",
                    "anullsrc=r=48000:cl=stereo",
                    "-t",
                    "4",
                    "-c:v",
                    "libx264",
                    "-threads",
                    "2",
                    "-preset",
                    "ultrafast",
                    "-crf",
                    "10",
                    "-c:a",
                    "aac",
                ])
                .arg(&original)
                .status()
                .unwrap()
                .success()
        );

        let original_bytes = fs::read(&original).unwrap();
        let target = 160_000;
        assert!(original_bytes.len() as u64 > target);
        let updates = Cell::new(0);
        let (export, size, _) = compress(
            &original,
            target,
            "Software",
            "Auto",
            |_, attempt, percent| {
                if attempt == 0 {
                    return;
                }
                assert!((1..=ATTEMPTS).contains(&attempt) && percent <= 99);
                updates.set(updates.get() + 1);
            },
        )
        .unwrap();
        assert!(updates.get() > 1);
        assert!(size > 0 && size <= target);
        assert_eq!(size, fs::metadata(&export).unwrap().len());
        let (duration, audio_tracks, h264) = probe(&export).unwrap();
        assert!((duration - 4.0).abs() < 0.1 && audio_tracks == 1 && h264);
        assert!(
            Command::new("ffmpeg")
                .args(["-v", "error", "-xerror", "-i"])
                .arg(&export)
                .args(["-f", "null", "-"])
                .status()
                .unwrap()
                .success()
        );
        assert!(compress(&original, 10_000, "Software", "Auto", |_, _, _| {}).is_err());
        assert_eq!(fs::read(original).unwrap(), original_bytes);
        assert_eq!(fs::read(collision).unwrap(), b"existing clip");
        assert_eq!(fs::read_dir(&dir).unwrap().count(), 3);

        let noisy = dir.join("short noisy clip.mp4");
        assert!(
            Command::new("ffmpeg")
                .args([
                    "-v",
                    "error",
                    "-f",
                    "lavfi",
                    "-i",
                    "testsrc2=size=1280x720:rate=30,noise=alls=100:allf=t+u",
                    "-t",
                    "0.2",
                    "-c:v",
                    "libx264",
                    "-preset",
                    "ultrafast",
                    "-crf",
                    "12",
                ])
                .arg(&noisy)
                .status()
                .unwrap()
                .success()
        );
        let attempts = Cell::new(0);
        let (export, size, _) = compress(&noisy, 10_000, "Software", "Auto", |_, attempt, _| {
            attempts.set(attempt)
        })
        .unwrap();
        assert!((2..=ATTEMPTS).contains(&attempts.get()));
        assert!(size <= 10_000);
        let (duration, audio_tracks, h264) = probe(&export).unwrap();
        assert!((duration - 0.2).abs() < 0.02 && audio_tracks == 0 && h264);
        assert_eq!(fs::read_dir(&dir).unwrap().count(), 5);

        let fell_back = Cell::new(false);
        let (fallback, size, encoder) = compress_with(
            &noisy,
            20_000,
            || {
                Some((
                    "Test hardware".into(),
                    vec!["-c:v".into(), "lith-invalid-encoder".into()],
                ))
            },
            |name, _, _| fell_back.set(fell_back.get() || name == "Software fallback"),
        )
        .unwrap();
        assert!(fell_back.get());
        assert_eq!(encoder, "Software fallback");
        assert!(size <= 20_000);
        assert!(probe(&fallback).is_ok());
        assert_eq!(fs::read_dir(&dir).unwrap().count(), 6);

        let multi = dir.join("multi");
        fs::create_dir(&multi).unwrap();
        let source = multi.join("separate-tracks.mp4");
        assert!(
            Command::new("ffmpeg")
                .args([
                    "-v",
                    "error",
                    "-f",
                    "lavfi",
                    "-i",
                    "testsrc2=size=160x90:rate=24:duration=2",
                    "-f",
                    "lavfi",
                    "-i",
                    "sine=frequency=440:sample_rate=48000:duration=2",
                    "-f",
                    "lavfi",
                    "-i",
                    "sine=frequency=880:sample_rate=48000:duration=2",
                    "-map",
                    "0:v:0",
                    "-map",
                    "1:a:0",
                    "-map",
                    "2:a:0",
                    "-c:v",
                    "libx264",
                    "-preset",
                    "ultrafast",
                    "-crf",
                    "24",
                    "-c:a",
                    "aac",
                    "-b:a",
                    "64k",
                ])
                .arg(&source)
                .status()
                .unwrap()
                .success()
        );
        let original = fs::read(&source).unwrap();
        let (export, size, _) =
            compress(&source, 200_000, "Software", "Auto", |_, _, _| {}).unwrap();
        assert!(size <= 200_000);
        let (duration, audio_tracks, h264) = probe(&export).unwrap();
        assert!((duration - 2.0).abs() < 0.1 && audio_tracks == 2 && h264);
        assert!(
            Command::new("ffmpeg")
                .args(["-v", "error", "-xerror", "-i"])
                .arg(&export)
                .args(["-f", "null", "-"])
                .status()
                .unwrap()
                .success()
        );
        assert_eq!(fs::read(&source).unwrap(), original);
    }
}
