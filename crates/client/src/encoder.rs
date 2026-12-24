use std::fs;
use std::io;
use std::process::{Command, Stdio};
use std::time::{Duration, Instant};

#[cfg(unix)]
pub(crate) fn ffmpeg_ok(args: &[&str]) -> bool {
    ffmpeg_probe(args).unwrap_or(false)
}

fn ffmpeg_probe(args: &[&str]) -> io::Result<bool> {
    let mut child = Command::new("ffmpeg")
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

pub fn detect(mode: &str) -> io::Result<(String, Vec<String>)> {
    let software = || {
        ffmpeg_probe(&[
            "-hide_banner",
            "-loglevel",
            "error",
            "-f",
            "lavfi",
            "-i",
            "color=s=128x128:r=1",
            "-frames:v",
            "1",
            "-c:v",
            "libx264",
            "-f",
            "null",
            "-",
        ])
    };
    if mode == "Software" {
        return software()?
            .then_some((
                "Software".into(),
                vec![
                    "-c:v".into(),
                    "libx264".into(),
                    "-preset".into(),
                    "veryfast".into(),
                ],
            ))
            .ok_or_else(|| {
                io::Error::new(io::ErrorKind::NotFound, "libx264 encoder is unavailable")
            });
    }
    let vaapi = (cfg!(unix) && mode != "NVENC")
        .then(|| fs::read_dir("/dev/dri").ok())
        .flatten()
        .into_iter()
        .flatten()
        .filter_map(Result::ok)
        .map(|entry| entry.path())
        .find(|path| {
            path.file_name()
                .is_some_and(|s| s.to_string_lossy().starts_with("renderD"))
                && ffmpeg_probe(&[
                    "-hide_banner",
                    "-loglevel",
                    "error",
                    "-vaapi_device",
                    &path.to_string_lossy(),
                    "-f",
                    "lavfi",
                    "-i",
                    "color=s=128x128:r=1",
                    "-frames:v",
                    "1",
                    "-vf",
                    "format=nv12,hwupload",
                    "-c:v",
                    "h264_vaapi",
                    "-f",
                    "null",
                    "-",
                ])
                .unwrap_or(false)
        });
    let nvenc = || {
        ffmpeg_probe(&[
            "-hide_banner",
            "-loglevel",
            "error",
            "-f",
            "lavfi",
            "-i",
            "color=s=128x128:r=1",
            "-frames:v",
            "1",
            "-c:v",
            "h264_nvenc",
            "-f",
            "null",
            "-",
        ])
    };
    match mode {
        "Auto" | "Hardware" | "VAAPI" if vaapi.is_some() => Ok((
            "VAAPI".into(),
            vec![
                "-vaapi_device".into(),
                vaapi.unwrap().to_string_lossy().into_owned(),
                "-vf".into(),
                "format=nv12,hwupload".into(),
                "-c:v".into(),
                "h264_vaapi".into(),
            ],
        )),
        "Auto" | "Hardware" | "NVENC" if nvenc()? => {
            Ok(("NVENC".into(), vec!["-c:v".into(), "h264_nvenc".into()]))
        }
        "Auto" if software()? => Ok((
            "Software".into(),
            vec![
                "-c:v".into(),
                "libx264".into(),
                "-preset".into(),
                "veryfast".into(),
            ],
        )),
        _ => {
            if mode == "VAAPI" {
                ffmpeg_probe(&["-version"])?;
            }
            Err(io::Error::new(
                io::ErrorKind::NotFound,
                if mode == "Auto" {
                    "no usable H.264 encoder found"
                } else {
                    "selected hardware encoder is unavailable"
                },
            ))
        }
    }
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
    if !args.iter().any(|arg| arg == "h264_vaapi") {
        args.extend(["-pix_fmt".to_owned(), "yuv420p".to_owned()]);
    }
    args
}
