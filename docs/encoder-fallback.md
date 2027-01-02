# Checking recording encoder recovery

A setting is a preference, not proof of working hardware. `lith-client --check`
tries local encoders; Diagnostics shows the detected adapter vendors and the
encoders that pass their probe separately. A detected GPU can lack a usable
driver. Only vendor categories are reported, not serial numbers or device IDs. If a selected card
cannot start, or FFmpeg stops accepting frames, recording tries libx264 (H.264)
instead. It does not change saved preferences. The new encoder, output size,
target frame rate and bitrate, and reason remain in Diagnostics after the
notification disappears. This describes the requested rate, not measured FPS.

Software errors still use the bounded restart policy. A missing FFmpeg or
unusable software encoder is an error, not a successful recovery. Audio device
or capture-size changes do not by themselves trigger a hardware fallback.

The last unfinished piece can be incomplete. Compatible segments retain their
numbering and replay history. A codec, size, or track change starts a separate
series rather than joining incompatible streams. Subsequent replay saves cover
the newest series; Record everything keeps completed parts as separate clips.
Existing saved clips are not modified.

## Deterministic checks

- `cargo test --locked -p lith-client encoder::session::tests`
- `cargo test --locked -p lith-client saves_live_replays_and_recovers_after_encoder_exit`

The latter uses a **simulated** named hardware choice backed by real FFmpeg
software encoding. It terminates Lith's owned encoder during an active replay,
saves before and after the switch, checks retained footage and the persistent
fallback reason, and decodes each export. This does not certify a GPU.

On an isolated Linux audio server (never a real user session), run
`LITH_ISOLATED_PIPEWIRE=1 cargo test --locked -p lith-client isolated_desktop_audio_stays_in_sync_after_hardware_fallback -- --ignored --nocapture`.
It compares a synthetic visual cue with a tone ending after an encoder crash,
checks the saved pre-crash clip for byte equality, and checks stream end times.

Workspace gates on a host with Lith's build dependencies:
`cargo fmt --all -- --check`, `cargo check --locked --workspace --all-targets`,
`cargo clippy --locked --workspace --all-targets -- -D warnings`, and
`cargo test --locked --workspace`.

## Physical verification (pending unless accompanied by a recording)

| Host | Paths to check |
| --- | --- |
| Windows, NVIDIA | Automatic and explicit NVENC |
| Windows, AMD / Intel | Explicit AMF / QSV; these remain experimental, not forced on by Automatic |
| Linux, AMD / Intel | VAAPI with a working render node and device permissions |
| Linux, NVIDIA | NVENC on a supported driver |

Use a disposable game/desktop session with a local synthetic flash and click;
never attach private screen or microphone footage. Record OS, GPU model,
driver, FFmpeg and Lith versions, encoder/codec settings, and measured outcome.
Start replay and Record everything, save a clip, and note the active encoder.
In a controlled test, terminate **only that disposable Lith encoder child**.
Allow two completed segments, save again, and stop Record everything. Confirm
the switch and its reason in Diagnostics, decode both replays and all recording
parts, check the flash/click at both ends, and confirm the first saved file is
byte-identical. Repeat with an unavailable device at startup. Document any
gap at interruption and distinguish it from continuing drift. Record unsupported
or untested combinations explicitly; never infer GPU results from CI.
