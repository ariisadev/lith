# Lith

Lith is a small instant replay recorder. Linux uses the ScreenCast desktop portal and PipeWire. The Windows preview uses Windows Graphics Capture for the primary display. Both encode H.264 with FFmpeg and keep a short rolling buffer. The Iced window starts and stops the buffer and saves completed video segments as MP4 clips.

## Status

V0.1 preparation is in progress. The build and synthetic export tests can run without a compositor. Live screen and audio capture still need testing on a compatible Wayland desktop before a release is tagged.

## Linux requirements

- Linux with a Wayland compositor and working ScreenCast portal implementation (`xdg-desktop-portal` plus a backend for your desktop)
- PipeWire and its development headers (`libpipewire-0.3` and SPA headers)
- FFmpeg with the `libx264` encoder; VAAPI or NVENC support is optional
- `ffprobe` for clip metadata and export verification, and `xdg-open` to open clips and folders
- For desktop audio, FFmpeg with the `pulse` input and a PulseAudio-compatible server, such as PipeWire with `pipewire-pulse`
- Rust toolchain supporting edition 2024, Cargo, `pkg-config`, C compiler, and Clang/libclang for PipeWire bindings
- A writable XDG runtime directory or XDG cache directory

On Debian/Ubuntu, the build packages are typically `libpipewire-0.3-dev`, `libspa-0.2-dev`, `libclang-dev`, `pkg-config`, and `build-essential`. Runtime packages vary by desktop; install `ffmpeg`, `pipewire`, `xdg-desktop-portal`, and the matching portal backend. No network service or account is used.

## Build and install

```sh
cargo build --release -p lith-client
./packaging/install.sh
```

The install script places `lith-client` and a desktop entry under `${PREFIX:-$HOME/.local}`. Set `DESTDIR` for staging a package. To run without installing:

```sh
cargo run --release -p lith-client
```

The server crate is a scaffold and is not part of the recorder or release package.

## Windows preview

1. On a Windows x64 desktop, extract `lith-windows-x64.zip` to a folder you can write to.
2. Install a Windows FFmpeg build with `libx264`. Add its `bin` folder to your user PATH, then open a fresh PowerShell and check both tools:

   ```powershell
   Get-Command ffmpeg, ffprobe
   ffmpeg -hide_banner -encoders | Select-String libx264
   ```

3. Run `lith-client.exe` from the extracted folder. Choose **Software** for the first recording. Start the buffer, move a window on your primary display, and save a clip once the replay meter shows available time.

The ZIP contains Lith and this README. It does not include FFmpeg or codecs. If you plan to redistribute an FFmpeg build, review the exact binary's license, corresponding-source and notice obligations, and any codec distribution requirements. Builds with libx264 use GPL components. See [FFmpeg's licensing notes](https://ffmpeg.org/legal.html).

To build and package from source with Rust and MSVC build tools on Windows:

```powershell
cargo build --locked --release -p lith-client
./packaging/package-windows.ps1
```

Open **Settings → Audio**, enable desktop audio, and choose the default playback device or a specific output. Lith uses WASAPI loopback, so the selected device is a sound output. When an active output disappears or the system default changes while recording the default, Lith stops the buffer and keeps completed segments available. Save any replay you need, then restart recording with the current device. If a device fails at startup, Lith can continue video-only and shows a warning.

Set the global Save replay shortcut under **Settings → Shortcuts**, for example `Ctrl+Shift+F9`. The shortcut is registered when the buffer starts and released when it stops. If Windows reports a conflict, change the shortcut and restart the buffer. Ctrl+S with Lith focused and the Save clip button still work.

Windows preferences use `%APPDATA%\Lith`, replay storage uses `%LOCALAPPDATA%\Lith\Replay`, and the default clip folder is `%USERPROFILE%\Videos\Lith`. A display size change stops capture and leaves completed segments available to save. Native Windows capture and audio still need a Windows desktop test.

## Use

1. Open **Settings** to choose a quality preset or set resolution, FPS, bitrate, and replay duration yourself. `Source` uses the captured dimensions. Recording settings take effect the next time you start the buffer.
2. On **Home**, start the buffer and, on Linux, approve the ScreenCast prompt. The replay meter counts finished segments, including during warm-up.
3. Use **Save clip** or the shortcut shown on Home. Successful saves appear in **Clips**.
4. Open **Clips** to search and sort the current output folder or open, rename, and delete an existing MP4. Delete removes the file after confirmation.

Select a clip and use **Smart Export** to set a maximum size in MB (1 MB = 1,000,000 bytes). Choose a preset or enter a custom size. Edit the presets under **Settings → Storage**. Lith shows progress and saves an H.264 MP4 copy beside the original, preserving every audio track. **Auto** uses your recorder encoder preference and detects VAAPI or NVENC when that preference is Auto. **Hardware** probes VAAPI and NVENC regardless of the recorder preference. The export can fall back to **Software**, and the success message shows which encoder wrote the copy. A very small target can require several attempts or fail with a prompt to increase the limit.

Settings are stored in `$XDG_CONFIG_HOME/lith/settings.toml`, which defaults to `$HOME/.config/lith/settings.toml`. Appearance can follow the system theme or use a fixed light or dark theme.

The Clips page browses the configured output folder. Changing that folder takes effect for capture on the next start. If you save from the current buffer after changing folders, use **Open** next to the saved clip on Home to reach it.

Use Ctrl+1 through Ctrl+3 to switch pages, Ctrl+R to start or stop recording on Home, and Ctrl+S to save a clip or apply settings. In Clips, Ctrl+F focuses search, and the arrow keys select a clip when focus is outside a text field.

Desktop audio is enabled by default for new installations. Use **Record desktop audio** to change it. On Linux, enter `@DEFAULT_MONITOR@` or a playback monitor source name. The Windows page lists available output endpoints.

Microphone recording is off by default. Enable **Record microphone** in Settings to select a PulseAudio-compatible input, set its recording gain, or mute it. The gain affects Lith's recorded mix and does not change the system microphone volume. On Windows, Lith lists available input devices. If a microphone cannot start, Lith continues without it and reports a warning. **Audio tracks** can be **Mixed**, **Separate**, or **Mixed + separate**; the last mode puts the compatible mix first, followed by desktop and microphone tracks. Linux Settings shows active PipeWire playback applications; use **Refresh applications** to update the snapshot. Application-specific isolation and a live input meter are not available yet.

If the audio source cannot start, Lith reports the problem and records video only. If recording fails after starting, use **Save clip** to recover the completed segments before starting a new buffer.

The default output is `$XDG_VIDEOS_DIR/Lith` when that variable is available, otherwise `$HOME/Videos/Lith`. The replay buffer lives in a private `lith` directory under `$XDG_RUNTIME_DIR`, or under the XDG cache directory when runtime storage is unavailable. Lith removes its active buffer when stopped and cleans buffers left by dead processes on the next start. A small queue drops frames if encoding cannot keep up. Longer encoder stalls may appear as repeated frames in the clip.

Lith prunes old segments against a 512 MiB live buffer budget. High bitrate settings can shorten the retained history. An export can temporarily keep its selected segments on disk while recording continues.

`Auto` tries an accessible VAAPI render device, then NVENC, then `libx264`. The probes encode a synthetic frame; this checks whether FFmpeg can use the encoder at startup, not whether a real screen capture has been verified. Select `Software` to avoid hardware probing. A selected hardware encoder that fails its probe produces an error.

## Global shortcut and compositor bindings

Lith requests the GlobalShortcuts portal with the preferred trigger shown in the window. Your desktop may show a shortcut approval dialog or assign a different trigger. If the portal is unavailable, the window and this command still work:

```sh
lith-client save
```

Configure a compositor keybinding to run that command. For example, in Sway add `bindsym F9 exec lith-client save` to your own Sway config; in Hyprland add `bind = , F9, exec, lith-client save` to your own Hyprland config. Other desktops can use their keyboard shortcut settings to launch the same command. Lith does not edit compositor files. The command exits with an error when Lith is stopped, warming up, or export fails. The command socket is private to the current user.

## Limits and support

| Area | Status |
| --- | --- |
| Linux compile, formatting, Clippy, unit tests | Passed locally; CI workflow added, run pending |
| Iced window startup | Rendered in an isolated virtual KWin session |
| ScreenCast portal and PipeWire capture | Implemented; live Wayland verification pending |
| GlobalShortcuts portal | Implemented with CLI fallback; compositor verification pending |
| CLI socket save | Verified the stopped-buffer response against a running instance in virtual KWin |
| VAAPI and NVENC | Runtime probe implemented; no GPU has been verified |
| Software `libx264` | Runtime fallback implemented; end-to-end playback verification pending |
| Desktop audio | Synthetic AAC export tested; live PulseAudio and PipeWire capture and sync unverified |
| GNOME, KDE, Sway, Hyprland | Unverified individually |
| Windows | Cross-target compilation and synthetic tests pass; native WGC and WASAPI runtime checks pending |

Capture currently accepts negotiated BGRx and BGRA raw frames. A format or resolution change during recording stops the buffer with an error. Restart it to renegotiate. Multiple audio tracks, per-application audio isolation, and multi-monitor selection are not implemented. Export uses completed segments at a nominal two-second cadence. Clip length is approximate, particularly at low frame rates and during warm-up. The newest partial segment is omitted.

Choose an output filesystem that supports hard links. Lith uses them to publish finished clips without replacing an existing file.

## Development checks

```sh
cargo fmt --all -- --check
cargo check --workspace
cargo clippy --workspace --all-targets -- -D warnings
cargo test --workspace
```

Project roadmaps and release notes are kept locally and are not included in the repository.
