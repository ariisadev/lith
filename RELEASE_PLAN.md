# Lith V0.1 audit and release plan

This plan is ordered by the chance of losing a recording or reporting a false success. The local workspace is the source of truth for this work.

## Audit

- Recorder: fixed paths included a developer home directory and a shared `/dev/shm` buffer. Startup deleted that buffer. PipeWire wrote to FFmpeg on the capture callback, ignored negotiated format metadata and stride, and had no way to stop the capture loop.
- Export: segment wrap could overwrite files during remux. Export ignored FFmpeg's status, treated an empty warm-up buffer as success, and reused one concat manifest.
- Wayland: the shortcut portal was mandatory. There was no command for compositor keybindings or clear response to permission denial.
- UI/build: the Iced window was a counter. The workspace required clang and mold through a local Cargo config. There were no release docs or CI.

## Implementation stages

1. **Capture and process lifecycle.** Use a private XDG runtime/cache buffer, negotiate PipeWire raw format, repack stride, queue frames to a writer, select an available encoder with software fallback, and stop both threads and FFmpeg. Cover frame layout and settings bounds in tests.
2. **Clip integrity.** Use monotonic segment names, two-second keyframe intervals, completed segments only, private hard-link snapshots, chronological concat, unique output names, and status/size checks. Cover ordering and failure cleanup in tests.
3. **Wayland control.** Use GlobalShortcuts when available, keep capture usable if it fails, expose `lith-client save` over a private Unix socket, and surface portal errors.
4. **GUI.** Connect start/stop/save and recording settings to the recorder; keep capture, encoding, and export off the UI thread.
5. **Release.** Remove the linker override; add installable desktop packaging, CI, dependency and compositor instructions, and an explicit support matrix.

## Release gate

The prior independent review reproduced overlapping timestamps when nominal segment durations were used for H.264/AAC without B-frames. Export now uses the durations in FFmpeg's completed segment index. The automated 29 FPS fixture covers the previously failing packet layout. Hardware encoders still need machine testing.

Run formatting, compilation, Clippy, and tests in CI. Use this checklist in the maintainer's Wayland session and record the compositor, portal backend, PipeWire and FFmpeg versions, and GPU and driver where applicable.

- [ ] Launch Lith, deny or cancel screen sharing, then retry and approve. Try closing Lith with the chooser open.
- [ ] Select Software and start a buffer. Check the recording state and try saving immediately. After warm-up, save twice in quick succession and verify that Lith reports each outcome and keeps existing clips intact.
- [ ] Check that Home shows usable replay only after segments finish and that new saves appear in Clips. Search, sort, preview, open, rename, and delete a disposable clip. Verify the delete confirmation can be cancelled.
- [ ] Change settings, restart Lith, and verify the saved preferences. Resize the window and check keyboard access and contrast in both themes.
- [ ] Play a software clip and check the requested resolution, frame rate, and approximate replay length. Record past the replay duration and confirm that the buffer stops growing.
- [ ] Enable desktop audio and play a video with a visible and audible sync cue. Save a clip and check synchronization near its start and end. Repeat with a named monitor source, audio disabled, an invalid source, and a source disconnected mid-recording. Check the reported error or fallback.
- [ ] Save via the approved portal shortcut and by running `lith-client save` in the same desktop session. On a system without GlobalShortcuts, check the GUI and CLI fallback. Confirm the CLI returns an error while the buffer is stopped.
- [ ] Stop, start again, and close Lith while recording. Verify that FFmpeg exits, the portal stops sharing, and the temporary replay directory and command socket are cleaned up.
- [ ] Repeat capture and playback with Auto and each supported hardware encoder on a system with that GPU. Record which encoder actually ran, along with any fallback or error.

Use `ffprobe -v error -show_streams -show_format CLIP.mp4` to confirm stream types and durations. For a closer look at alignment, use `ffprobe -v error -show_packets -show_entries packet=stream_index,pts_time,dts_time,duration_time CLIP.mp4`.

Record machine results before requesting maintainer approval to tag V0.1.
