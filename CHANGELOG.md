# Changelog

## Unreleased

### Added

- The tray icon on Windows shows Lith's symbol in the colour of the taskbar, with a dot while instant replay is on and a triangle for a problem.
- Windows can open Lith at login, in the tray and without a window. It is off until you turn it on in Settings.
- Screens wider than 4096 pixels are recorded in full size, in HEVC, if the graphics card can do that. Otherwise the picture is made to fit, as before.
- Experimental: AMD (AMF) and Intel (Quick Sync) graphics cards can be chosen on Windows. **Automatic** does not use them yet.
- Settings let you choose H.264 or HEVC, apart from the encoder. They show what this PC can do, and which encoder and format are in use. AV1 is listed with the reason that it is not possible yet.
- `lith-client --check` lists every encoder and the largest screen it takes.
- Studio exports in other shapes: 9:16, 1:1 and 16:9, filled with zoom and position or fitted over black or a blurred copy of the picture, in a chosen size and quality. A project that uses a shape cannot be opened by an older Lith.
- A running Studio export can be cancelled, and a failed one says what FFmpeg reported. It keeps running when another clip is opened, and quitting asks before stopping it.
- Tray icon on Windows: closing the window keeps instant replay running, starting Lith again brings the window back, and the menu saves, records and quits.
- An installer for Windows, beside the ZIP: Start menu entry, optional desktop shortcut, and an uninstaller that keeps clips and settings.
- Settings open a folder window on Windows as well, open the clip folder in the file manager, and refuse a folder that Lith cannot write to.
- Notifications on Windows when a replay is saved, and when recording stops while the window is closed.
- Windows: the yellow border around the recorded screen can be hidden under Recording. It is off until you turn it on, needs Windows 11, and Windows may ask for permission.
- Settings show Lith's version and can look for a newer stable or alpha version. Lith asks GitHub only when you press the button, and you download it yourself.
- Record one window instead of the whole screen. On Windows an app is chosen under Recording, on Linux the desktop offers its windows. When that window is closed, recording stops and never goes on with the screen.
- Search the library by name, game and date words such as "yesterday", "march" or "2026-12-30", and show only clips of today, this week or this month.
- While choosing several clips, the arrow keys move between them and Space marks one.
- An option on the Games page turns instant replay on when a Steam game starts, and off again when it ends. It is off until you turn it on, games can be left out, and it does not turn replay back on after you turned it off.

### Changed

- Lith keeps still if Windows or the Linux desktop is set to show fewer animations. **Reduce motion** does the same for Lith alone.
- Windows: Diagnostics shows how many channels the recorded playback device has.
- On Linux, recording at 4K takes about a quarter of the processor time it took, because pictures are handed to FFmpeg instead of being copied.
- New installations sort new clips by the Steam game that is running. It stays off for everybody who already has settings, unless they turned it on.
- 8K screens are recorded at half their size. Every frame is kept, where most were lost before.
- The usual clip folder is made when Lith opens, not with the first clip.
- The tray says when Lith is closing and still finishes your recordings.
- When the recorded picture changes its size, Lith waits until the size stays the same for 0.3 seconds. A window that is dragged larger no longer starts an encoder for every step.
- Thumbnails are kept on disk, up to 256 MB, so they show at once after a restart.

### Fixed

- Names in the sidebar stay readable while the highlight moves past them.
- Opening and leaving Studio moves the page to its new place instead of jumping there.
- Windows: on devices with four channels, the two rear speakers were recorded in the middle instead of on their own sides.
- Tab scrolls to the control it moves to, and pick lists, sliders, app checkboxes and game cards work by keyboard.
- The focus ring shows on the Overview panel and the bars over the page.
- A long clip name no longer squeezes Export out of Studio's header.
- A full row of game filters can be scrolled with a normal mouse.
- A message is shown again when the same thing happens again.
- Delete can be confirmed by pressing Delete again.
- Copied or restored clips keep their date instead of all reading "Just now".
- Uninstalling on Linux also removes the entry that opens Lith at login.
- Studio's ruler no longer repeats a time, and an upright video gets a taller preview.
- Names that do not fit on a card or in Studio end with "…".
- Diagnostics uses two columns where there is room, and some hints are in plainer words.
- On Windows, pressing a shortcut twice within a second did nothing the second time.
- Lith no longer stalls for most of a second when thousands of clips are selected.
- Exported pictures did not have the size and shape that Studio showed.
- A continuous recording that ends early or fails is announced with a notification and a sound, and the reason stays in the window.
- Changing the microphone settings while replay runs no longer makes the tray claim the opposite of what is recorded.
- A warning about damaged settings stays when instant replay turns on by itself.
- Games are recognized when Steam, a library or a game folder sits behind a link on Linux, or when Steam is installed outside Program Files on Windows.
- On Windows, a game that another signed-in person plays no longer turns on your instant replay.
- Declining the desktop's shortcut dialog no longer brings it back every 20 seconds, and Open shortcut settings asks again.
- After the window crashed, the tray and a second start say so instead of claiming that a recording is being finished.
- The login switch shows whether Lith really starts after login, an entry left pointing at a moved program is renewed, and it goes back if the settings cannot be saved.
- A clip that is replaced or renamed while its thumbnail is made no longer leaves another clip's picture in the cache.
- Videos from phones, which say how they are to be turned, are edited and exported as they are shown.
- Studio placed titles and pictures wrongly in its preview of videos that are not 16:9.

## 0.1.0-alpha.1 (31 December 2026)

### Added

- Lith adds itself to the application menu on Linux and the Start menu on Windows when it first runs. Delete the entry and it stays away; move Lith and the entry follows.
- Lith has its logo: in the sidebar, as the icon of the program, its window and its entry in application menus on Linux and Windows, and in the tray on Linux, with a dot while instant replay is on and a triangle for a problem.
- Lith is licensed under the GNU General Public License, version 3 or later.
- New interface: one panel for the recorder with a line that fills as footage is ready, large clip pictures with actions on hover, game filters, favorites, selecting several clips, and dark and light themes in ivory and grey.
- Studio is a timeline with film, a waveform for each sound track, text, pictures and music. Everything is edited by dragging, saved automatically and can be undone, and exports show their progress.
- Continuous recording beside the replay buffer, recovered on the next start after a crash.
- Diagnostics for capture size, encoder, frame counts, buffer use, free storage and recent notices.
- Tray icon on Linux: closing the window keeps the buffer running, and opening Lith again brings the window back.
- A sound when a replay is saved or cannot be saved, and on Linux a notification too.
- Options to open Lith at login and start the buffer when it opens.
- RGBx and RGBA screen capture, and a remembered screen choice on Linux.
- Alt+F9 turns instant replay on or off from anywhere, and `lith-client toggle` does the same. Both shortcuts work as long as Lith runs, and Settings shows what the desktop really assigned.
- After replay is turned off, its footage can still be saved for a minute. Turning it on again within that time continues the same footage. The time can be changed.
- Every button and switch can be reached with Tab and used with Enter or Space.
- The Windows package brings FFmpeg along, so nothing has to be installed. Its complete source is kept with each release.
- Diagnostics counts gaps in sound, lost blocks and interruptions by the sound device, and shows how long the last save took. `lith-client --check` says which FFmpeg is used and whether it works.
- A failure sound when recording cannot start or stops by itself, if alert sounds are on.
- On Windows, Lith's own crashes are written to `crash.log`, and `ffmpeg.log` keeps its messages across encoder restarts.
- Studio accepts GIF pictures.
- Download archives for Linux, with an install and uninstall script, and for Windows, each with a SHA-256 file.

### Changed

- The recorder keeps running if the window crashes.
- Lith redraws its window only when something changes.
- Deleted clips go to the desktop's trash instead of being erased.
- Renaming a clip keeps its Studio edits.
- Saving a replay waits for the moment you pressed save instead of dropping the last seconds.
- VAAPI converts colour on the GPU. FFmpeg's CPU use at 1080p60 fell from 73% to 20% of one Ryzen 5 5600 core.
- An encoder crash, long stall or resolution change starts a new encoder and recording continues.
- Audio sources reconnect after a device or audio server restart.
- On Windows, the settings say that only NVIDIA cards can encode; other cards use the processor.
- Studio parts have a minimum length. Projects with no parts or overlapping parts are treated as damaged.
- The replay buffer moves to disk when runtime memory is too small for it.

### Fixed

- On Windows, recorded sound was torn into short pieces, because blocks were placed by a clock that lags behind.
- Saving a replay could hold up the recording while files were linked, which lost picture and sound on slow or scanned disks.
- Windows no longer opens console windows.
- Studio edits open again after the clip folder was moved, and other videos that moved along are found.
- A missing video no longer keeps a whole Studio project from opening. You can say where the video is now.
- Damaged settings and Studio edits are kept as `.damaged` files instead of being lost, and valid settings still apply.
- Software-encoded recordings had a gap of two frames, two seconds after they started.
- Games running through Proton were not detected.
- Recording lost nearly all audio with FFmpeg 9, and microphones failed to open.
- Desktop audio played ahead of video by the encoder's startup time.
- Microphone and per-application audio had regular dropouts.
- HD clips showed shifted colours.
- 60 FPS capture of a 60 Hz display repeated frames.
- Mixing halved the volume of each source.
- On Windows, a file still held by a crashed encoder ended the recording instead of being cleaned up later.
- Quitting during an export could leave a hidden Lith that kept recording.
- Pressing Enter in the search field could delete a clip.
- One damaged piece no longer blocks recovering the rest of a recording, and recordings that cannot be recovered are reported.
- Opening Lith twice at once could start two copies or crash.
- Studio previews stopped when background audio ended early.
- Sound missing after a device interruption could be closed up instead of staying silent.
- Restarting the encoder could reuse a file number that the replay buffer still listed.
- A replay buffer index that could not be read for a moment stopped a continuous recording from collecting footage.
- Trimming the last part in Studio with Magnet off could crash.
- A video or music file that was still loading could change the next Studio project you opened.
- Renaming a clip could leave its Studio edits under the old name.
- An older autosave could overwrite newer Studio edits, and a failed one counted as saved.
- Pictures with `%` in their name did not open in Studio.
- On Windows, a microphone or playback device that was unplugged stayed silent after it came back, and four such changes within a minute ended the recording. It now goes on with silence and uses the device again.
- On Windows, sound could tear while a game and the encoder used every core, because it was fetched into a very small buffer at normal priority.
- Long recordings had a short hole or a cut in their sound every few minutes, because no sound device keeps time exactly like the computer. Sound now stays within about 10 ms without them.
- A full disk could cost the whole replay, although its footage was still there. It is kept now, and Lith says that the disk is full.
- A recording could not be recovered after a power cut if its last pieces were empty, and long recordings could not be joined on slow disks.
- Turning replay on and cancelling at once could delete the footage that was kept from before.
- Clips are written to the disk completely before the recording they were made from is deleted.
- A new clip folder is used at once, and one that was removed is made again. Before, saves failed until replay was turned off and on.
- Saving a replay that filled its 512 MB failed now and then, and stopping a recording could cut off its last second.
- A recording that a crash interrupted is recovered as soon as Lith opens, not only when instant replay is turned on.
- Screens wider than 4096 pixels, such as 5120×1440, could not be recorded with a graphics card, and **Automatic** used the processor, which was too slow for them. The picture is now made to fit.
- Sound was thrown away when FFmpeg was held up for more than about 200 ms, which was heard as crackling while the PC was busy. It can now wait for two seconds.
- On Windows, two copies of Lith could run at once. A second one now shows a message.
- The first seconds of a continuous recording could be missing if a replay was being saved when it began.
- On Linux, a sound source that hung made clips silent without a word. It is now started again.
- Overview says when the save shortcut could not be set up, instead of only showing the one that works inside Lith.
