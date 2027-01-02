# Windows test checklist

For the first alpha. Do the **core run** first (about 20 minutes), then the rest when you have time. Tick a box only if you saw the expected result. If not, write down what happened and carry on.

Test PC: Ryzen 5 5600, Radeon RX 9060 XT.

**AMD graphics are new on Windows and untested.** **Automatic** still uses your processor. To try the card, choose **AMD graphics (experimental)** under **Recording → Advanced → Record with**, and repeat the core run with it.

## Get the ZIP

1. Sign in to GitHub and open the release pull request.
2. Under **Checks**, open the CI run and download the **lith-windows-x64** artifact from the run's summary page.
3. The download is a ZIP that holds `lith-windows-x64.zip` and `SHA256SUMS-windows.txt`. Extract it.
4. In PowerShell, in that folder, compare the two values. They must match (capital letters do not matter):

   ```powershell
   (Get-FileHash .\lith-windows-x64.zip -Algorithm SHA256).Hash
   Get-Content .\SHA256SUMS-windows.txt
   ```

5. Extract the whole `lith-windows-x64.zip` into a new, empty folder. It creates a `Lith` folder.

## Core run

### Fresh start

- [ ] In PowerShell run `Get-Command ffmpeg`. **Expected:** "not recognized". If FFmpeg is found, note it; the next step must still name Lith's own copy.
- [ ] In the `Lith` folder run `./lith-client.exe --check | Out-String`. **Expected:** both `ffmpeg` and `ffprobe` paths are inside `Lith\ffmpeg`, and a line says `Encoders: Software works, Automatic uses Software`. Below it, `AMF` should work on your Radeon.
- [ ] Double-click `lith-client.exe`. Windows may warn about an unknown publisher. **Expected:** the Lith window opens, with no console window. Its logo, two dark parts beside a grey band on an ivory tile, is on `lith-client.exe`, in the title bar, on the taskbar and in Alt+Tab, and Lith is in the Start menu.

### Instant replay

- [ ] Under **Recording**, keep **Record desktop sound** on, turn **Record my microphone** on and pick your microphone. Save changes.
- [ ] On **Overview** press **Turn on**. **Expected:** "Instant replay is on" and the line starts to fill.
- [ ] Wait 40 seconds with something moving on screen, then press **F9**. **Expected:** a sound, and a new clip under **Clips** and in `%USERPROFILE%\Videos\Lith`.
- [ ] Play the clip. **Expected:** about the last 30 seconds (a few seconds more or less is fine), ending when you pressed F9, smooth, with your main screen.

### Sound, both together

- [ ] Play music and talk, then save. **Expected:** both are clear, with no crackle, gaps, speed or pitch changes.

### Sync

- [ ] Play a video with a visible click or flash that makes a sound, and clap once in front of the microphone while you play it. Wait 20 seconds, do both again, and save. **Expected:** at the start and at the end of the clip, the click is heard when it is seen. Your clap lines up the same way both times (compare it with the video you saw).

### Audio reliability on real hardware (#51)

Use a private test scene with a repeatable flash and click, not a call or someone
else's gameplay. Record **Windows build, Lith commit, device/driver, format,
sample rate/channels**, spatial setting, microphone state and encoder. Mark
missing hardware **not tested**, not passed.

1. With desktop sound on, run the same scene twice on stereo and on each available
   multichannel device (quad, 5.1 or 7.1). Play a different short click on each
   side. Repeat with microphone off and on. Listen for missing/reversed speakers,
   spikes, silence in otherwise continuous audio and unexpected mic pickup.
2. Run **Record everything** for at least 30 minutes during ordinary gameplay.
   Include a flash/click near the start, every five minutes and at the end.
   Save replays with F9 during the run, including while exporting a previous clip.
   Compare the flash frame and click onset at each marker in the long recording
   and in corresponding replay/Studio exports. Report offsets in milliseconds,
   the video frame rate, any growing drift and the exact time of audible faults.
   Matching audio/video *durations* alone do not prove sync.
3. For DTS Headphone:X, also do the **Sound that seems to come from a room** A/B/C
   comparison below. A roomy playback effect is not evidence of lost samples.
   Save Diagnostics before stopping. Keep the clips locally and share only
   consented, sanitized excerpts if needed.

### Saving many times during a recording

- [ ] Press **Record everything**. Press **F9** ten times, about 5 seconds apart. Then press **Stop recording**. **Expected:** ten replay clips and one long clip, all of them play, and the long one has no jumps or silent parts at the moments you saved.

### Starting twice, closing, reopening

- [ ] With Lith open behind another window, start `lith-client.exe` again. **Expected:** the open window comes to the front. Only one Lith window stays. Repeat with the window minimized.
- [ ] Close the window while replay is on. **Expected:** the window goes away, a notification says once that Lith still runs, and its icon (a ring with a dot) is in the tray, perhaps behind the **^** arrow.
- [ ] Press **F9** with the window closed. **Expected:** a sound, a "Replay saved" notification and a new clip.
- [ ] Left-click the icon. **Expected:** the window comes back, with replay still on. Close it again and start `lith-client.exe`. **Expected:** the same.
- [ ] Right-click the icon. **Expected:** a menu that closes when you click elsewhere. Try **Turn off instant replay**, **Turn on instant replay** and **Record everything**. The icon is an empty ring while replay is off.
- [ ] Turn on **Open Lith at login** under **Settings → Startup and alerts**, then sign out and in. **Expected:** Lith is in the tray, without a window, and nothing is being recorded. Turn it off again.
- [ ] In Task Manager, restart **Windows Explorer**. **Expected:** the icon comes back within a few seconds.
- [ ] While **Record everything** runs, right-click the icon and choose **Quit Lith**. **Expected:** the long clip is saved, the icon goes away, and Task Manager shows no `lith-client.exe` or `ffmpeg.exe` after a few seconds.
- [ ] Open Lith again. **Expected:** your settings and clips are still there, and **Turn on** works.

## The rest

### One app instead of the screen

- [ ] Open a game or a video player in a window. **Recording → What to record**, choose it, save, turn replay on. Put another window in front of it, wait 10 seconds, save. **Expected:** the clip shows only the app, also where the other window covered it.
- [ ] Drag the app's window to another size for a few seconds. **Expected:** replay stays on, says that the size changed, and a clip from after that is fine.
- [ ] Minimize the app for 10 seconds, bring it back, save. **Expected:** the picture stands still for that time and moves again, and sound goes on.
- [ ] Close the app. **Expected:** recording stops and says that the window was closed. **F9** still saves what was recorded. The clip never shows the desktop.
- [ ] Turn replay on while the app is closed. **Expected:** Lith says that it has no open window.
- [ ] Choose a game with anti-cheat, if you have one, and record it in borderless and in exclusive full screen.

### The yellow border

- [ ] Turn replay on. **Expected:** Windows draws a yellow border around the screen, and the tray icon has a dot.
- [ ] **Recording → Hide the yellow border**, save, turn replay off and on. Allow it if Windows asks. **Expected on Windows 11:** no border, and the tray icon and **Overview** still show that Lith records. Save a clip and play it.
- [ ] If Windows asked: refuse it once (**Settings → Privacy & security → Screenshot borders**), and turn replay off and on. **Expected:** Lith records with the border and says why.
- [ ] On Windows 10, if you have it: the same. **Expected:** Lith records with the border and says that this Windows always shows it.

### Clip folder

- [ ] Before the first recording, **Settings → Open folder** opens `Videos\Lith`.
- [ ] **Choose…** opens Windows' folder window. Cancel it. **Expected:** nothing changes.
- [ ] Choose a new folder on another drive, save, and record a clip. **Expected:** it is in that folder.
- [ ] Type `C:\Windows\Lith` and save. **Expected:** Lith says that it cannot save clips there, and keeps the old folder.

### Sound, one at a time

- [ ] Microphone off, desktop sound on. Turn replay off and on, play music, talk, save. **Expected:** music only.
- [ ] Desktop sound off, microphone on. Same again. **Expected:** your voice only.
- [ ] Both on again for the tests below.

### Sound that seems to come from a room

One PC with DTS Headphone:X recorded desktop sound that seemed to come from a room. The cause is not known. These clips tell the possible ones apart. Use the same 20 seconds of stereo music each time, with the microphone **off** in Lith.

- [ ] Clip A: the headphone effect on, as you normally use it. Note the **Audio** line in **Diagnostics**, with its number of channels.
- [ ] Clip B: the effect off (right-click the speaker icon in the taskbar, **Spatial sound**, **Off**; also turn it off in the DTS app). Turn replay off and on, and note the same line again.
- [ ] Play A and B with the effect **off**. If only A sounds like a room, Windows hands Lith the sound with the effect already in it. If both sound clean now, the effect was applied a second time while playing the clip.
- [ ] Clip C: the effect on and the microphone **on**, playing over speakers. If only C sounds like a room, the microphone hears the speakers.
- [ ] If B sounds like a room as well, record the same music with another program, such as OBS, and compare.

### Device change while recording

Set **Speakers or headphones** to **Default playback device** and the microphone to **Default microphone**.

- [ ] With replay on, switch the default output in Windows (speakers to headphones). Play music for 20 seconds and save. **Expected:** replay stays on, Lith says that the sound was interrupted, and the new device's sound is in the clip.
- [ ] Unplug and replug the microphone. Talk for 20 seconds and save. **Expected:** replay stays on and the voice is back.
- [ ] Unplug and replug it five times within a minute, then save. **Expected:** replay stays on, and the clip also has footage from before.

### Video format

- [ ] Open Settings, **Advanced**. After a moment, **Record with** and **Video format** mark what this PC cannot do. Compare that with your graphics card.
- [ ] Choose HEVC, save, start instant replay and save a clip. **In use** under **Video format** and **Encoder** in Diagnostics name HEVC, and the clip plays in Lith.
- [ ] Choose **Processor** with HEVC. Lith says that it uses H.264, and the clip plays.

### Continuous recording

- [ ] Press **Record everything**, leave it for 10 minutes, then stop. **Expected:** one clip of about 10 minutes that plays to the end, with sound still in sync.

### A game

Pick an FPS with a frame counter. Use the same place or benchmark both times.

- [ ] Close Lith and note the FPS.
- [ ] Turn replay on (30 FPS, **Balanced**) and note the FPS. **Expected:** some loss, because the processor encodes. The game stays playable.
- [ ] Repeat at 60 FPS and note it.
- [ ] Press **F9** in the game. **Expected:** the clip saves while the game has focus and shows the game without long freezes.
- [ ] Press **Alt+F9** twice. **Expected:** replay turns off, then on.
- [ ] Open **Diagnostics**. Note **Dropped, encoder busy** and **Skipped, encoder stalled**.

### Studio

- [ ] Under **Clips**, choose **Edit** on a clip. Cut it (**S**), remove one part, add a text and a music file. **Expected:** preview plays with the changes.
- [ ] Press **Back to clips**, then open the same clip again. **Expected:** the edits are still there.
- [ ] Press **Export**, then **Play export**. **Expected:** the video matches the preview and the original clip is unchanged.

### Recovery after ending it in Task Manager

- [ ] Press **Record everything**, wait 1 minute, then end `lith-client.exe` in Task Manager (**Details** tab, **End task**). Note whether `ffmpeg.exe` also goes away.
- [ ] Open Lith. **Expected:** **Diagnostics** shows "Recovered" with a file name, and that clip plays up to nearly the moment you ended Lith.

### Installer

Quit Lith first. This does not touch the copy from the ZIP.

- [ ] Run `lith-windows-x64-setup.exe` from the **lith-windows-x64-setup** artifact, and choose the desktop shortcut. **Expected:** Windows may warn about an unknown publisher but does not ask for an administrator, and Lith opens at the end.
- [ ] Run it again while Lith is running. **Expected:** it asks you to quit Lith.
- [ ] Turn on **Open Lith at login**, quit Lith and uninstall it under **Settings → Apps**. **Expected:** the program, both shortcuts and the login entry are gone. Your clips and settings are still there.

## Results

| Test | Pass or fail | Notes |
| --- | --- | --- |
| Fresh start | | |
| Instant replay | | |
| Sound together | | |
| Sync, start and end | | |
| Many saves | | |
| Twice, close, reopen | | |
| Sound one at a time | | |
| Room sound, clips A, B, C | | Channels in A and B: |
| Device change | | |
| Continuous recording | | |
| Game FPS: Lith off | | |
| Game FPS: on, 30 / 60 | | |
| Studio | | |
| Task Manager recovery | | |

## What to send back

- This table.
- **Diagnostics → Copy report**, taken before you close Lith, because it covers the current run.
- `%LOCALAPPDATA%\Lith\ffmpeg.log`, and `%LOCALAPPDATA%\Lith\crash.log` if it exists.
- One bad clip, if you have one.

Check them for private content first. The report leaves out your home folder's name but can name clip files, the logs can contain full paths, and a clip shows your screen and records your voice.
