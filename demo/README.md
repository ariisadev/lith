# Lith demo

Lith is an instant replay recorder and clip editor: press a key and the last seconds of your game
are saved as a video. This folder holds the program, three invented games' worth of sample clips and
scripts that keep it all apart from anything else on your PC.

Lith is an alpha. The samples are drawn and synthesised by a script; none of them is real game
footage, and each is marked "Sample".

## Start it

Unpack the whole archive into a folder you can write to, then:

- **Linux** (Wayland, with `ffmpeg`, `ffprobe` and PipeWire): run `./start-demo.sh`
- **Windows**: double-click `start-demo.cmd`. Windows may warn that the publisher is unknown.

The first start takes a few seconds longer while the demo prepares its clips. If your own Lith is
running, quit it first: both would ask for the same shortcuts.

## Five minute tour

1. **Overview.** The latest clips, and whether instant replay is on.
2. **Turn on replay.** Press **Turn on**. On Linux your desktop asks which screen to record. This
   records your real screen, so pick something you are happy to see in a clip.
3. **Save.** Do something for a few seconds, then press **F9** or **Save replay**. The clip appears
   first in the list. Turn replay off when you are done.
4. **Clips.** Type in the search box, try **All time / Today / This week**, then the chips for
   *Favorites*, *Skyline Rally*, *Ember Keep* and *Orbit Courier*. **Games** shows them by game.
5. **Studio.** Open *Last lap drift on the neon straight* and press **Edit**: three parts from two
   videos, a title, a sticker and music that fades. *Delivery to the amber
   ring* is an upright 9:16 video for a phone (see **Format**), and *Duel under the red moon* is a
   simple trim.
6. **Export.** In Studio, **Export** makes a new video in your clips. To make a copy under a size
   limit, click a clip, scroll its details, choose 8, 10 or 25 MB and press **Make copy**.
7. **Diagnostics.** The encoder in use, dropped frames and recent problems, with **Copy report**.

## Start over

`./start-demo.sh --reset` (Windows: `start-demo.cmd --reset`) brings back the original clips and
settings. Your demo data is not deleted: it moves to a `data-before-reset-...` folder, and you are
asked first if you made videos of your own. Do this too if you move the folder and Studio then
misses a picture or music.

## What is experimental

- The whole program: it passes its automated tests, but real desktops, games and PCs still need
  testing.
- The Windows version even more so. For a first test choose **Processor** under
  **Recording → Advanced → Record with**.
- On Linux the sample clips all count as made on the day you first started the demo, so **Today**
  and **This week** show all of them.
- Global shortcuts need a desktop that offers them. Otherwise use the buttons.

## Remove it

Quit Lith from its tray icon and delete the folder.

Two things lie outside it: clips you delete inside the demo go to your desktop's trash or Recycle
Bin, and your desktop may remember the screen-sharing approval and shortcuts. On Windows, leave
**open at login** off: that switch is shared with an installed Lith.

## Privacy

Nothing leaves your PC. There is no account and nothing is uploaded. Lith goes online only if you
press **Settings → About → Look for updates**, which asks GitHub for the list of releases.
