# Lith

Lith is a small Linux/Wayland instant replay recorder. It captures a monitor through the ScreenCast desktop portal and PipeWire, encodes H.264 with FFmpeg, and keeps a short rolling buffer. The Iced window starts and stops the buffer and saves completed video segments as MP4 clips.

## Status

V0.1 preparation is in progress. The build and synthetic export tests can run without a compositor. Live screen and audio capture still need testing on a compatible Wayland desktop before a release is tagged.

## Requirements

- Linux with a Wayland compositor and working ScreenCast portal implementation (`xdg-desktop-portal` plus a backend for your desktop)
- PipeWire and its development headers (`libpipewire-0.3` and SPA headers)
- FFmpeg with the `libx264` encoder; VAAPI or NVENC support is optional
- `ffprobe` for clip metadata and `xdg-open` to open clips and folders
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

## Use

1. Open **Settings** to choose a quality preset or set resolution, FPS, bitrate, and replay duration yourself. `Source` uses the captured dimensions. Recording settings take effect the next time you start the buffer.
2. On **Home**, start the buffer and approve the ScreenCast prompt. The replay meter counts finished segments, including during warm-up.
3. Use **Save clip** or the shortcut shown on Home. Successful saves appear in **Clips**.
4. Open **Clips** to search and sort the current output folder or open, rename, and delete an existing MP4. Delete removes the file after confirmation.

Settings are stored in `$XDG_CONFIG_HOME/lith/settings.toml`, which defaults to `$HOME/.config/lith/settings.toml`. Appearance can follow the system theme or use a fixed light or dark theme.

The Clips page browses the configured output folder. Changing that folder takes effect for capture on the next start. If you save from the current buffer after changing folders, use **Open** next to the saved clip on Home to reach it.

Use Ctrl+1 through Ctrl+3 to switch pages, Ctrl+R to start or stop recording on Home, and Ctrl+S to save a clip or apply settings. In Clips, Ctrl+F focuses search, and the arrow keys select a clip when focus is outside a text field.

Enable **Record desktop audio** to include system playback. Use `@DEFAULT_MONITOR@` to select the default playback monitor at startup, or run `pactl list short sources` and enter a playback monitor name. Custom names are passed to the audio server, which controls source routing if a device disappears. Point the setting at a monitor to avoid recording a microphone.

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
| Windows | Not implemented in V0.1 |

Capture currently accepts negotiated BGRx and BGRA raw frames. A format or resolution change during recording stops the buffer with an error. Restart it to renegotiate. Microphone mixing, multiple audio tracks, multi-monitor selection, and Windows capture are outside V0.1. Export uses completed segments at a nominal two-second cadence. Clip length is approximate, particularly at low frame rates and during warm-up. The newest partial segment is omitted.

Choose an output filesystem that supports hard links. Lith uses them to publish finished clips without replacing an existing file.

## Development checks

```sh
cargo fmt --all -- --check
cargo check --workspace
cargo clippy --workspace --all-targets -- -D warnings
cargo test --workspace
```

See [RELEASE_PLAN.md](RELEASE_PLAN.md) for the audit, stages, and machine release gate.
