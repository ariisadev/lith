<h1 align="center">
  <picture>
    <source media="(prefers-color-scheme: dark)" srcset="crates/client/assets/brand/lith-logo-dark.svg">
    <img src="crates/client/assets/brand/lith-logo-light.svg" alt="Lith" height="72">
  </picture>
</h1>

<p align="center">
  <b>Press a key and the last 30 seconds of your game are saved as a video.</b><br>
  An instant replay recorder that keeps everything on your PC. No account, no uploads.
</p>

<p align="center">
  <a href="https://github.com/ariisadev/lith/actions/workflows/ci.yml"><img alt="CI status on main" src="https://img.shields.io/github/actions/workflow/status/ariisadev/lith/ci.yml?branch=main&style=flat-square&label=CI&labelColor=242321"></a>
  <a href="LICENSE"><img alt="Licence: GPL 3.0 or later" src="https://img.shields.io/badge/licence-GPL--3.0--or--later-6848b8?style=flat-square&labelColor=242321"></a>
  <img alt="Written in Rust" src="https://img.shields.io/badge/built_with-Rust-6848b8?style=flat-square&labelColor=242321">
  <img alt="Platforms: Linux, and an early Windows version" src="https://img.shields.io/badge/platform-Linux_%7C_early_Windows-6848b8?style=flat-square&labelColor=242321">
  <img alt="Status: alpha" src="https://img.shields.io/badge/status-alpha-cdbbff?style=flat-square&labelColor=242321">
</p>

<p align="center">
  <a href="#install">Install</a>&emsp;
  <a href="#features">Features</a>&emsp;
  <a href="#troubleshooting">Troubleshooting</a>&emsp;
  <a href="#what-has-been-tested">What has been tested</a>
</p>

<picture>
  <source media="(prefers-color-scheme: dark)" srcset="docs/images/overview-dark.png">
  <img src="docs/images/overview-light.png" alt="Lith's Overview page while instant replay is on, with a Save replay button and the latest clips">
</picture>

<p align="center"><sub>The real interface. The footage and games in these pictures are made up.</sub></p>

> [!WARNING]
> **Lith is an alpha.** Expect bugs, and do not rely on it for footage you cannot lose. It passes its automated tests, but real desktops, games and Windows PCs still need testing. See [what has been tested](#what-has-been-tested).

## How it works

1. **Turn on instant replay.** Lith records your screen and sound, and keeps only the last seconds or minutes. You choose how long.
2. **Play.** Old footage is deleted as new footage arrives, so the replay does not fill your disk.
3. **Press save.** The kept footage becomes a normal MP4 file, and recording goes on.

Lith aims to be a local alternative to Medal and NVIDIA ShadowPlay. It does not inject anything into games. On Linux it records through your desktop's own screen sharing.

## Install

Download the newest version from the [releases page](https://github.com/ariisadev/lith/releases), and compare it with its `SHA256SUMS` file.

- **Linux:** extract `lith-linux-x86_64.tar.gz` and run `./lith/packaging/install.sh`. See below for what Lith needs.
- **Windows (experimental):** run `lith-windows-x64-setup.exe`, or extract the whole `lith-windows-x64.zip` and run `lith-client.exe` without installing it. FFmpeg is included. Windows may warn that the publisher is unknown. Nobody has tested it with a real game yet.

Lith adds itself to your application menu, or to the Start menu, when it first runs. If you delete that entry, it stays away.

You can also build both versions yourself with a current stable [Rust toolchain](https://rustup.rs):

### Linux

Lith needs a Wayland desktop with screen sharing support, PipeWire, and FFmpeg 5.1 or newer with `libx264`. Fedora's own `ffmpeg-free` lacks `libx264`. The downloaded version is for x86-64 and runs on Debian 12, Ubuntu 24.04 and newer systems. Ubuntu 22.04 is too old: Lith starts there, but its FFmpeg cannot save clips. To build it:

```sh
git clone https://github.com/ariisadev/lith.git
cd lith
cargo build --locked --release -p lith-client
./packaging/install.sh
```

Lith, its icon and its menu entry are copied into `~/.local`. To remove them, run `./packaging/uninstall.sh`.

<details>
<summary>Packages needed to build and run</summary>

- **To build on Debian or Ubuntu:** `build-essential pkg-config libclang-dev libpipewire-0.3-dev libspa-0.2-dev libasound2-dev`
- **To run:** `ffmpeg` (including `ffprobe`), `pipewire`, `xdg-desktop-portal` and the portal backend for your desktop
- **To look for updates:** `curl`
- **For desktop audio:** `pipewire-pulse` or PulseAudio, and an FFmpeg with the `pulse` input
- **To open clips and folders:** `xdg-open`, usually from `xdg-utils`

</details>

<details>
<summary>Other install locations and your own archive</summary>

Set `PREFIX` to install somewhere else (use it again when you uninstall), or `DESTDIR` to stage a package.

To pass Lith on to others, collect the licences of the libraries it uses first, then pack it:

```sh
cargo install --locked --version 0.9.3 --features cli cargo-about
cargo about generate --fail --locked \
  --manifest-path crates/client/Cargo.toml \
  --config packaging/about.toml \
  --output-file target/THIRD-PARTY-LICENSES.txt \
  packaging/licenses.hbs
./packaging/package-linux.sh
```

This creates `target/lith-linux-x86_64.tar.gz` with the program, the install and uninstall scripts and the licences. That archive needs a glibc at least as new as the build machine's.

</details>

### Windows (early version)

The Windows version is experimental. It starts and records on a real PC, but it has had little testing.

> [!IMPORTANT]
> On Windows, **Automatic** uses graphics cards only from **NVIDIA (NVENC)**. AMD and Intel cards can be chosen under **Recording → Advanced**, but nobody has tested them yet. Without them your processor does the encoding.

To build the ZIP file you also need the MSVC build tools. In PowerShell, inside the cloned folder:

```powershell
# So the program needs no Visual C++ runtime
$env:RUSTFLAGS = '-C target-feature=+crt-static'

cargo install --locked --version 0.9.3 --features cli cargo-about
cargo about generate --fail --locked `
  --manifest-path crates/client/Cargo.toml `
  --config packaging/about.toml `
  --output-file target/THIRD-PARTY-LICENSES.txt `
  packaging/licenses.hbs
cargo build --locked --release -p lith-client
./packaging/package-windows.ps1
./packaging/test-windows.ps1
```

This downloads a fixed version of FFmpeg, checks its checksum, packs everything into `target/lith-windows-x64.zip` and checks the result. Then:

1. Extract the whole ZIP file, and keep its `ffmpeg` folder beside `lith-client.exe`. You do not have to install FFmpeg or the Visual C++ runtime.
2. Run `lith-client.exe`. Windows may warn that the publisher is unknown.
3. For the first test, choose **Processor** under **Recording → Advanced → Record with**. Lith records the primary display.
4. You can close the window. Lith keeps running in the tray, where Windows may hide its icon behind the **^** arrow. Right-click the icon and choose **Quit Lith** to stop it.

Testing it? Follow the [Windows test checklist](docs/windows-testing.md).

<details>
<summary>Windows details</summary>

- **One copy:** only one copy of Lith runs at a time.
- **Check FFmpeg:** `./lith-client.exe --check | Out-String` shows which FFmpeg Lith uses and whether it can record with it. Without the `ffmpeg` folder, Lith looks for an installed one on your `PATH`.
- **Audio:** choose an output device under **Recording**. Lith records what that device plays, and reopens it if it disconnects or the default changes. That includes the sound Lith plays when a replay is saved; you can turn it off under **Settings → Startup and alerts**.
- **Sound problems:** **Diagnostics** counts short gaps, lost blocks and interruptions by the device, and shows how long the last save took.
- **Shortcuts:** set them under **Settings → Shortcuts**. If another program uses one, choose a different one.
- **Installer:** it installs Lith for you alone, without administrator rights, into `%LOCALAPPDATA%\Programs\Lith`. A newer one updates it. Uninstall it in Windows' settings; your clips, your settings and the replay buffer stay. To build it from the ZIP on Linux, install `nsis` and run `packaging/package-windows-installer.sh`.
- **Files:** settings are in `%APPDATA%\Lith`, the replay buffer in `%LOCALAPPDATA%\Lith\Replay`, and clips in `%USERPROFILE%\Videos\Lith`.
- **Logs:** `ffmpeg.log` (the encoder's messages) and `crash.log` (Lith's own crashes), both in `%LOCALAPPDATA%\Lith`.
- **FFmpeg licensing:** FFmpeg is a separate program under the GPL, version 3. Its licence, its origin and where to find its source code are in the `ffmpeg` folder. If you pass the ZIP file on, those duties pass on to you.

</details>

## Your first clip

These steps are for Linux.

1. Open Lith from your application menu, or run `lith-client`.
2. On **Overview**, press **Turn on** and approve the screen when your desktop asks.
3. Wait for the line to fill a little, then press **F9** or **Save replay**. Your desktop may ask you to confirm the shortcut or give it a different key.
4. Find the video under **Clips**, or in `~/Videos/Lith`.

You can close the window while you play. Lith keeps running in the tray; right-click its icon and choose **Quit Lith** to stop it. On desktops without a tray, such as standard GNOME, closing the window quits Lith and turns instant replay off.

**Alt+F9** turns instant replay on or off, also inside a game. If that was a slip, you have a minute: **F9** still saves the footage, and Alt+F9 again continues it.

## Features

### Recording

- **Instant replay:** save the last 2 seconds to 10 minutes. High quality settings can shorten the longest replays.
- **Continuous recording:** record a whole session while instant replay keeps running.
- **Sound your way:** desktop audio and your microphone, mixed or as separate tracks. On Linux you can record only the applications you choose.
- **Graphics card encoding:** VAAPI or NVENC on Linux and NVENC on Windows when available, the processor otherwise. H.264 by default, HEVC if you choose it and the card can do it, and for screens wider than 4096 pixels.
- **Safe footage:** Lith restarts a failed encoder, keeps your footage when the disk is full, and turns a recording that a crash interrupted into a clip.

### Clips

Search your clips by name, game or date, sort, rename and favorite them, and group them by game. If you like, instant replay turns itself on when a Steam game starts. **Smart Export** makes a copy that fits under a file size limit, such as 10 MB.

<img src="docs/images/clips.png" alt="The Clips page: a search box, a time filter, game filters and a grid of clip pictures">

### Studio

Cut clips on a timeline, and drag in text, pictures or music. Export in the shape of the video or as 9:16, 1:1 or 16:9, in the size and quality you choose. Edits save themselves and can be undone.

<img src="docs/images/studio.png" alt="Studio: a video preview above a timeline with text, picture, video and sound tracks">

### Out of the way

Lith runs from the tray with its window closed and tells you when a replay is saved. It can also open at login. It also has dark and light themes.

Lith does not go online by itself. Only **Settings → About → Look for updates** asks GitHub for the list of releases, without sending anything about you.

## Settings and controls

The defaults are 30 seconds at 30 FPS. Changes under **Recording** apply the next time you turn on instant replay.

| Setting | What it means | Good starting point |
| --- | --- | --- |
| Replay length | How far back a saved clip goes (2–600 s) | 30–60 seconds |
| Frame rate | How smooth the video looks (1–120 FPS) | 60 for games, 30 for slower PCs |
| Quality | Video detail per second (500–100,000 kbps in Advanced) | **Balanced** (6 Mbps), or **High** (12 Mbps) for fast games |
| Resolution | Size of the video (under Advanced, even sizes up to 7680×4320) | **Same as the screen** |
| Record with | The hardware that compresses the video (under Advanced) | **Automatic** |
| Sound tracks | Whether sounds are combined or kept apart for editing | **Mixed** |

The microphone is off until you turn it on.

Under **Settings → Startup and alerts**, Lith can turn on instant replay when it opens and play a sound for each saved replay. A sound also warns you if recording fails. It can also open at login and show notifications. Alert sounds end up in recordings of desktop audio.

<details>
<summary>Keyboard shortcuts inside Lith</summary>

| Where | Shortcut | Action |
| --- | --- | --- |
| Anywhere | `Ctrl+1` to `Ctrl+6` | Switch pages (Overview, Clips, Games, Recording, Settings, Diagnostics) |
| Anywhere | `Ctrl+S` | Save changes on Recording or Settings, or save a replay when ready |
| Overview | `Ctrl+R` | Turn instant replay on or off |
| Clips | `Ctrl+F` | Focus the search box |
| Clips | `Ctrl+A` / `Ctrl+click` | Select all matching clips / select or unselect one |
| Clips | Arrow keys / `Enter` / `Delete` / `Esc` | Move selection, open, move to trash (asks first), or cancel |
| Studio | `Space` | Play or pause |
| Studio | `S` / `I` / `O` | Split, set start, or set end at the playhead |
| Studio | `M` / `N` | Magnet (ripple edits) / snapping, on or off |
| Studio | `Left` / `Right` (`+ Shift`) | Step the playhead by 0.1 s (1 s with `Shift`) |
| Studio | `Alt` + drag | Pause snapping while you drag |
| Studio | `Delete` / `Backspace` | Remove the selected part, overlay or music |
| Studio | `Ctrl+Z` / `Ctrl+Shift+Z` | Undo / redo |

Deleted clips go to your desktop's trash, where you can restore them.

</details>

<details>
<summary>Command line (Linux)</summary>

| Command | What it does |
| --- | --- |
| `lith-client save` | Save the current replay and print the clip's path |
| `lith-client toggle` | Turn instant replay on or off |
| `lith-client --background` | Start hidden in the tray (used when opening at login) |
| `lith-client --check` | Check `ffmpeg`, `ffprobe` and the available encoders |

</details>

## Troubleshooting

Open **Diagnostics** first. It shows the encoder in use, dropped frames and recent problems, and can copy a report.

| Problem | What to try |
| --- | --- |
| The wrong screen is recorded | On Linux, use **Recording → Choose another screen**, then turn on instant replay again. |
| FFmpeg or encoder errors | Run `lith-client --check` to see which `ffmpeg`, `ffprobe` and encoders Lith finds. |
| No desktop audio on Linux | Run `pactl info`. Lith needs `pipewire-pulse` or PulseAudio, and an FFmpeg with the `pulse` input. |
| The encoder keeps failing | Choose **Processor** under **Recording → Advanced**. If that works, check the graphics driver (on Linux with `vainfo` or `nvidia-smi`). |
| Dropped frames keep rising | Use graphics card encoding, then lower the frame rate or resolution. |
| "Not enough free space for the replay buffer" | Shorten the replay, lower the quality, or free disk space (on Linux under `~/.cache`). |
| The shortcut does nothing | See below. |

### If the shortcut does not work

Some Linux desktops do not let applications register global shortcuts. Add shortcuts in your desktop's keyboard settings that run `lith-client save` and `lith-client toggle`. For example:

- **Sway:**
  ```text
  bindsym F9 exec lith-client save
  bindsym Alt+F9 exec lith-client toggle
  ```
- **Hyprland:**
  ```text
  bind = , F9, exec, lith-client save
  bind = ALT, F9, exec, lith-client toggle
  ```

## What has been tested

| Area | Status |
| --- | --- |
| Automated tests on Linux | Pass |
| 1080p at 60 FPS for 60 seconds, generated video | Passes with VAAPI on an RX 9060 XT and with software encoding on a Ryzen 5 5600 |
| Sound in time with video | Within 0.1 s in a test audio setup |
| Tray icon, closing and reopening the window | Tested on KDE Plasma (Wayland). Not tested on a real Windows PC yet |
| Real screen, game and microphone capture on Linux | Not tested yet |
| GNOME, Sway, Hyprland | Not tested yet |
| NVENC | Implemented, not tested on a real card |
| Effect on game FPS | Not measured yet |
| Windows | Automated tests pass. Starts on one real PC. Recording there had torn sound, and the fix is not confirmed on real hardware |

Known limits:

- Lith records one screen or one window at a time. On Windows the screen is the main one.
- Clip lengths are approximate, because footage is stored in pieces of about two seconds.
- There is no live microphone level meter.

## More detail

<details>
<summary>Where files are stored on Linux</summary>

- **Clips:** `$XDG_VIDEOS_DIR/Lith`, or `~/Videos/Lith`. You can change this in Settings.
- **Settings:** `$XDG_CONFIG_HOME/lith/settings.toml`, or `~/.config/lith/settings.toml`.
- **Replay buffer:** a private folder under `$XDG_RUNTIME_DIR`, which is usually memory. If there is not enough room, Lith uses the cache folder on disk. The buffer is limited to 512 MiB, so high quality settings can shorten long replays. It is removed when you stop, and leftovers from a crash are cleaned up on the next start.

</details>

<details>
<summary>What happens when something goes wrong</summary>

- **The encoder crashes or stalls:** Lith restarts it and keeps the finished footage. **Automatic** then switches to software encoding. After repeated failures within a minute the replay stops, but you can still save what it holds.
- **The computer cannot keep up:** Lith drops frames instead of using more and more memory. Short stalls look like repeated frames, and stalls over two seconds leave a jump.
- **A sound source disappears:** on Linux, Lith records silence and reconnects when it returns. If a source cannot start, recording continues without it.
- **The screen size changes:** replays use the older footage until the new size has a finished piece. A continuous recording is split into separate clips.
- **Lith crashes during a continuous recording:** turning on instant replay again recovers the copied footage. Recording also ends by itself when less than 512 MiB of disk space is left.

</details>

<details>
<summary>Encoders and Smart Export</summary>

Lith records H.264 video. **Automatic** tries VAAPI (Linux), then NVENC, then software encoding, using a short test each time. If you choose an encoder that does not work, Lith reports an error instead of switching.

Smart Export writes an H.264 copy beside the original and keeps every audio track. Sizes use 1 MB = 1,000,000 bytes. Very small sizes can need several attempts or fail. You can edit the sizes under **Settings → Clips**.

</details>

<details>
<summary>Audio options</summary>

- **Desktop audio** is on by default. On Linux the source is `@DEFAULT_MONITOR@` or the name of a playback monitor.
- **Chosen apps**, on Linux, records up to eight application streams at once.
- **Audio tracks** can be **Mixed**, **Separate** or **Mixed + separate**. The last one puts the combined track first, so ordinary players still play everything.
- **Microphone volume** changes only the recording, not your system's microphone level.

</details>

## Development

Running the full test suite requires `ffmpeg` (with `libx264`) and `ffprobe` on `PATH`, plus the Linux build packages listed above.

```sh
cargo fmt --all -- --check
cargo check --workspace
cargo clippy --workspace --all-targets -- -D warnings
cargo test --workspace
```

<details>
<summary>Workspace layout and slow tests</summary>

- `crates/client`: desktop interface, recorder, Studio editor, Smart Export, tray and global shortcuts
- `crates/shared`: frame pacing, frame gate and Windows capture helpers
- `crates/server`: unused scaffold

Tests marked `ignored` need a private PipeWire setup (`LITH_ISOLATED_PIPEWIRE=1`) or run for a minute, for example:

```sh
LITH_TEST_ENCODER=VAAPI cargo test --release -p lith-client sustains_1080p60 -- --ignored --nocapture
```

</details>

Changes are listed in the [changelog](CHANGELOG.md).

## Contributing

Please open an issue before you write a larger change. Outside code needs a contributor agreement that also lets the maintainer offer Lith under other licences. That agreement is not written yet, so ask first. See [CONTRIBUTING.md](CONTRIBUTING.md).

## Licence

Lith is free software under the [GNU General Public License](LICENSE), version 3 or later. You may use, share and change it. If you distribute it or a program based on it, you must do so under the same licence and provide the source code. It comes without any warranty.

Copyright © 2026 Ari ([ariisadev](https://github.com/ariisadev)). The interface uses the [Rubik](https://github.com/googlefonts/rubik) font under the [SIL Open Font License](crates/client/assets/fonts/OFL.txt). FFmpeg is a separate program with its own licence. The Windows package brings a copy along.
