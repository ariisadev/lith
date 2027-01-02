"""Generate a local test signal or inspect completed Lith MP4 files (no capture)."""

import argparse
import hashlib
import json
import os
import subprocess
import sys
from pathlib import Path


def run(argv):
    # No shell, no prompts, no inherited microphone/desktop input.
    return subprocess.run(argv, stdin=subprocess.DEVNULL, capture_output=True, check=True)


def fixture(ffmpeg, path):
    if os.path.lexists(path):
        raise FileExistsError("choose a new output file")
    # A small white square and a quiet, short tone start at odd seconds. The
    # moving background makes freezes visible without recording a real desktop.
    video = ("testsrc2=size=480x270:rate=30,"
             "drawbox=x=12:y=12:w=52:h=52:color=black:t=fill,"
             "drawbox=x=16:y=16:w=44:h=44:color=white:t=fill:"
             "enable='gte(mod(t,2),1)*lt(mod(t,2),1.1)'")
    tone = ("aevalsrc=exprs='0.1*sin(2*PI*880*t)*"
            "gte(mod(n,96000),48000)*lt(mod(n,96000),52800)':s=48000")
    run([ffmpeg, "-nostdin", "-v", "error", "-n", "-f", "lavfi", "-i", video,
         "-f", "lavfi", "-i", tone, "-t", "20", "-c:v", "libx264", "-threads", "1",
         "-pix_fmt", "yuv420p", "-c:a", "aac", "-ac", "2", "-f", "mp4", str(path.resolve())])


def inspect(ffmpeg, ffprobe, path, min_audio):
    if not path.is_file():
        raise ValueError("not a local file")
    src = ["-protocol_whitelist", "file,pipe", "-f", "mov", "-i", str(path.resolve())]
    # Do not publish paths, stream tags, device IDs, logs or media. Start/duration
    # come from the container, not from observed sync between a flash and tone.
    fields = ("index,codec_type,codec_name,width,height,avg_frame_rate,"
              "sample_rate,channels,start_time,duration")
    probe = run([ffprobe, "-v", "error", *src, "-show_entries",
                 f"stream={fields}", "-of", "json"])
    streams = [s for s in json.loads(probe.stdout)["streams"]
               if s.get("codec_type") in {"video", "audio"}]
    if not any(s["codec_type"] == "video" for s in streams):
        raise ValueError("no video stream")
    if sum(s["codec_type"] == "audio" for s in streams) < min_audio:
        raise ValueError("fewer audio streams than expected")
    run([ffmpeg, "-nostdin", "-v", "error", "-xerror", "-err_detect", "explode",
         "-abort_on", "empty_output_stream", *src, "-map", "0:v", "-map", "0:a?",
         "-f", "null", "-"])
    digest = hashlib.sha256()
    with path.open("rb") as f:
        for chunk in iter(lambda: f.read(1024 * 1024), b""):
            digest.update(chunk)
    return {"decode": "ok", "sha256": digest.hexdigest(), "streams": streams}


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--ffmpeg", default="ffmpeg")
    parser.add_argument("--ffprobe", default="ffprobe")
    sub = parser.add_subparsers(dest="action", required=True)
    sub.add_parser("fixture", help="create a 20-second marker MP4; never overwrite").add_argument(
        "output", type=Path)
    check = sub.add_parser("check", help="decode each completed clip, without modifying it")
    check.add_argument("--min-audio-tracks", type=int, default=1)
    check.add_argument("clips", nargs="+", type=Path)
    args = parser.parse_args()
    if args.action == "fixture":
        try:
            fixture(args.ffmpeg, args.output)
        except (OSError, subprocess.CalledProcessError):
            parser.exit(1, "Could not create fixture. Use a new filename and FFmpeg with lavfi, libx264 and AAC.\n")
        return 0
    if args.min_audio_tracks < 0:
        parser.error("--min-audio-tracks must be nonnegative")
    bad = False
    for i, path in enumerate(args.clips, 1):
        try:
            row = inspect(args.ffmpeg, args.ffprobe, path, args.min_audio_tracks)
        except (OSError, ValueError, KeyError, subprocess.CalledProcessError) as err:
            bad = True
            if isinstance(err, FileNotFoundError):
                reason = "file or executable not found"
            elif isinstance(err, subprocess.CalledProcessError):
                reason = "FFprobe could not inspect the MP4" if err.cmd[0] == args.ffprobe else "full decode failed"
            elif type(err) is ValueError:
                reason = str(err)
            else:
                reason = "could not read media or metadata"
            row = {"decode": "failed", "reason": reason}
        print(json.dumps({"clip": i, **row}))
    return int(bad)


if __name__ == "__main__":
    sys.exit(main())
