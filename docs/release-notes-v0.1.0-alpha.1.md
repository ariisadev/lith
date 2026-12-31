# Lith 0.1.0-alpha.1

Lith is an instant replay recorder: press a key and the last moments of your game are saved as a video. Everything stays on your computer. It runs on Linux, with an early Windows version.

This is a first alpha. Expect bugs, and do not rely on it for footage you cannot lose.

## What it does

- Instant replay of the last 2 seconds to 10 minutes (high quality settings can shorten long ones), and continuous recording.
- Footage survives a full disk, and a recording that a crash or a power cut interrupted becomes a clip on the next start.
- Desktop sound and microphone.
- A clip library with favorites and games, and smaller copies for sites with size limits.
- Studio: cut clips and add text, pictures and music.

## Downloads

- **Linux (x86-64):** needs Debian 12, Ubuntu 24.04 or something newer, a Wayland desktop with screen sharing, PipeWire, and FFmpeg 5.1 or newer with `libx264`. Ubuntu 22.04 has an older FFmpeg, with which Lith starts but cannot save clips. Fedora's own `ffmpeg-free` lacks `libx264`. Extract it and run `./lith/packaging/install.sh`, or start `./lith/target/release/lith-client` without installing it.
- **Windows (experimental):** extract the whole ZIP and run `lith-client.exe`. FFmpeg is included. Windows may warn that the publisher is unknown.

Lith adds itself to your application menu, or to the Start menu, when it first runs. If you delete that entry, it stays away.

Compare each download with its `SHA256SUMS` file.

## Known limits

- **The Windows version is experimental.** It has had one outside test on a real PC. While Lith records, Windows draws a yellow border around the screen. Desktop sound was reported to sound as if recorded in a room, on a PC with DTS Headphone:X turned on; the cause is not known yet. Sound may also crackle while a replay is saved. Please report either. It has no tray: closing the window quits Lith.
- On Windows, AMD and Intel graphics cannot encode, so the processor does. NVIDIA encoding has not been tested on a real card.
- Lith records one screen at a time. On Windows it is the main one.
- Clip lengths are approximate, because footage is stored in pieces of about two seconds.
- Graphics cards record at most 4096 pixels on each side, so larger screens are made to fit. 8K screens are still too much: in a test most frames were lost, and encoding them with the processor took more than 5 GB of memory.
- Quitting waits for a running Studio export.
- Studio cannot yet point a missing picture or music file to its new place. It can for videos.
- On Linux, GNOME, Sway and Hyprland are untested. The tray has been tested on KDE Plasma. Without a tray, as on standard GNOME, closing the window quits Lith.

## Report a bug

Open an [issue](https://github.com/ariisadev/lith/issues) and use the bug form. Include **Diagnostics → Copy report**. Check reports, logs and clips for private content first.
