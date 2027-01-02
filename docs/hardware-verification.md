# Physical capture evidence

Use this sheet with the [Windows checklist](windows-testing.md) and Linux steps below.
Test the **actual package under review**. A ZIP from the first alpha does not contain
later changes such as app capture or the installer. Do not copy a pass from another
commit, machine, or encoder.

**Privacy:** use a disposable local account, a blank desktop with notifications off,
and a clip directory outside your real library. Use only a game you can record.
Leave the mic off except for supervised, consented mic tests. Keep originals locally;
a result table, short redacted notes and clip fingerprints are usually enough.

## Start a report

- Date, Lith version **and** commit or CI run, archive/installer SHA-256:
- Physical machine, OS version/build, desktop/session/portal version on Linux:
- GPU(s), driver, screen resolution/refresh; FFmpeg and FFprobe versions:
- Desktop output and mic types, sample rates/channel counts; any spatial effect:
- Configured vs **actually selected** encoder (Diagnostics), codec, size/FPS, replay length:
- Clip IDs to SHA-256; diagnostics captured immediately after any failure (redact first):

Use one row per **machine × case × mode**. Duplicate rows for each GPU/driver
actually available. For each row record **PASS / FAIL / BLOCKED / NOT RUN**, observed
result, clip IDs, timing and limitation or next step. A blocked or unsupported case
is not a pass. A green build, software-only encode, isolated PipeWire, VM or Wine
run is not physical capture evidence. The table below starts entirely untested.

| Platform / case | What to do and observe | Result / evidence |
| --- | --- | --- |
| Windows game × windowed / borderless / exclusive fullscreen | For each mode, play, save with F9 while the game has focus and check the recorded source, motion, audio and sync. Record if the game actually entered exclusive mode. | NOT RUN |
| Windows border × default / allow / deny / older build (#32) | Observe the physical monitor (the border need not appear in the clip). Check Windows' prompt, actual border, tray/Overview recording indicator and saved clip. Report unsupported build or absent prompt, not inferred permission. | NOT RUN |
| Windows app capture (#35) | Choose a disposable player. Cover it with a different non-private window, resize continuously, minimize/restore, then close. Confirm only the chosen app appears, replay survives minimize/resize, closes without switching to desktop, and last footage saves. | NOT RUN |
| Linux screen / window / game | On native Wayland, record distro, desktop, portal backend and PipeWire version. Choose the screen via the portal, save; repeat selecting a player **window** obscured by a second harmless window. Test actual gameplay separately. Record the chooser's available source types and cancel behavior. No picker/unsupported mode: note backend, Diagnostics and how to repeat. | NOT RUN |
| Each platform: desktop / mic / mixed audio | Use the marker below. With only desktop enabled, listen for tone but no mic; with only mic enabled, use headphones and short spoken numbers; with both, hear both. Check separate tracks individually when enabled. On Windows duplicate desktop-only rows for stereo, multichannel and DTS on/off; record Windows endpoint format. | NOT RUN |
| Each platform: repeated saves + long capture | With a moving source, record continuously for at least 10 minutes, F9 ten times about 5 s apart while replay is armed. Play and fully decode **all ten** saves and the final clip. Check sync near start/end and around the save moments; report missing, short, black, frozen, corrupt or silent footage. | NOT RUN |
| Each platform: encoders (#53) | Run software baseline, then automatic and each available hardware path separately (AMD/NVIDIA/Intel as applicable). Record configured vs selected backend and codec. Keep a safe replay before trying an unsupported option. Record actual fallback/error and whether existing footage still plays; an available encoder in `--check` alone proves nothing about capture. Do not force a driver crash. | NOT RUN |
| Each platform: tray / hotkeys (#16) | Record what idle/on/saving/error looks like where observable. F9 with Lith hidden; reopen from tray and relaunch to verify one instance. Explicit Quit must finish a playable clip and leave no recorder/FFmpeg child. On Wayland distinguish native global registration from a desktop binding invoking `lith-client save`; record if tray/shortcuts are unavailable. | NOT RUN |
| Windows package (#40) | On a disposable standard account checksum the artifacts, clean install, verify shortcuts and launch, try upgrade while running (refused), quit, upgrade and launch again. Uninstall; program, shortcuts and login entry should be removed but test clips/settings remain. Note exact old/new versions and observed installer/SmartScreen prompts. Reinstalling the same build is **not** version-to-version upgrade evidence. | NOT RUN |
| Linux package | In a disposable account, follow the archive's install steps; open from the launcher and perform a save. Upgrade from an identified prior package, then uninstall with the archive script; verify program/menu entry removed and user clips preserved. | NOT RUN |

If a test fails, record the shortest reproduction, expected/observed result,
old/new settings, and before/after clip IDs. For Linux audio, check for the monitor
source and the FFmpeg `pulse` input; for missing screen sharing, check the session
and the desktop's screencast portal. For Windows audio and border permission follow
the matching sections of the [Windows checklist](windows-testing.md). For an encoder
failure repeat with Processor to separate capture from hardware encoding.

## A reproducible source and a full decode

Optional helper: Python 3.8+ and the same FFmpeg tools as Lith. It has **no**
device inputs, uploads or other dependencies. From the repository root:

```sh
python3 packaging/hardware-test/clip.py fixture marker.mp4
python3 packaging/hardware-test/clip.py check replay-01.mp4 replay-02.mp4
```

On Windows use `py -3` instead of `python3`. If FFmpeg is not on PATH, give
the bundled paths **before** the action (adjust for your extraction folder):

```powershell
py -3 packaging/hardware-test/clip.py --ffmpeg 'C:\Lith\ffmpeg\ffmpeg.exe' --ffprobe 'C:\Lith\ffmpeg\ffprobe.exe' check replay-01.mp4
```

The generated 20 s moving pattern has a small white square and a quiet 100 ms tone
together at 1, 3, …, 19 seconds. Loop it in a local player and capture it **with
Lith**. Checking the source MP4 itself is only a tool smoke test. Verification
needs the saved replays and final recording. In a timeline with frame stepping
and audio waveform, compare the square's first white frame with the tone onset
at the first and last complete marker. Record the signed offset (audio minus
video, in ms), the change between offsets and the measurement resolution
(one frame at 30 FPS ≈ 33 ms). Also watch/listen for black frames, gaps, crackle,
wrong source and gradually increasing delay. If you could not measure or listen,
record that limitation. Do not treat matching stream lengths as proof of sync.

`check` probes and fully decodes every supplied MP4, defaulting to at least one
video and one audio stream. Use `check --min-audio-tracks 2 ...` when testing
separate tracks; use `0` for video-only cases. Output is one JSON row per clip in
argument order: clip number, success/failure, SHA-256 and basic stream metadata
on success, but no paths or embedded tags. Nonzero exit means at least one clip
failed. It does not check the intended replay length, content, actual A/V sync,
silence or the Windows/Linux device path; review these yourself. Without Python,
use the bundled FFprobe for stream metadata and decode every clip with:

```sh
ffmpeg -nostdin -v error -xerror -err_detect explode -abort_on empty_output_stream -i replay-01.mp4 -map 0:v -map '0:a?' -f null -
```
