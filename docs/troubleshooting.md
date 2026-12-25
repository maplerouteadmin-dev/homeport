# Troubleshooting

The problems players run into most, and what to do about them. If yours
isn't here, ask in #help on [Discord](https://discord.gg/J3yEhxJBUa) or
[report it](https://github.com/maplerouteadmin-dev/homeport/issues/new/choose).

When something goes wrong, Homeport says what happened and what to try.
Start there. **Copy error** copies the message. **Report error** copies it
and opens the #error-reports forum on Discord: make a new post there and
paste it in. Posts in #error-reports are public, so check pictures and
logs for anything personal before you post. Game and system details are
only added if you tick the box for them.

- [Keys and fonts](#keys-and-fonts)
- [The wrong game file or update](#the-wrong-game-file-or-update)
- [Prepare game fails or takes long](#prepare-game-fails-or-takes-long)
- [C++ Build Tools (Windows)](#c-build-tools-windows)
- [Stutter, pop-in and slow frames](#stutter-pop-in-and-slow-frames)
- [Controllers](#controllers)
- [Steam Deck and Game Mode](#steam-deck-and-game-mode)
- [The game stops or won't start](#the-game-stops-or-wont-start)
- [Saves and backups](#saves-and-backups)
- [Where the logs are](#where-the-logs-are)
- [Sending us a report](#sending-us-a-report)

## Keys and fonts

**"No prod.keys in the usual places."** Click **Browse…** and pick your
`prod.keys`. It must be dumped from your own console (for example with
Lockpick_RCM). Homeport does not include keys and never downloads them.

**"Homeport could not open the game with the selected keys."** Your keys
are probably older than the game or its update. Newer games and updates
need newer keys. Dump fresh keys from your console after updating it, pick
them again, then press **Prepare game**.

**eShop games** also need `title.keys`. Set it under **Troubleshooting
tools** if it isn't found by itself.

**"Console fonts: not found."** Games need the console's fonts, which come
from its firmware. If you have installed your console's firmware in
Ryujinx or a yuzu-family emulator, Homeport finds it there. Otherwise
choose the firmware folder (or a folder of `.bfttf` fonts) under
**Troubleshooting tools**.

## The wrong game file or update

Homeport only prepares the versions listed in
[compatibility.md](compatibility.md). Each game's converted code is made
for one build of it.

**"<Game> needs update X; your files are Y."** Add the named update file
below the game (under Updates and DLC) and press **Prepare game** again.
You usually need to dump that update from your console after updating the
game on it. A newer update than the one listed won't work either, until
Homeport supports it.

**"is an update, not the base game."** You picked the update as the game.
Pick the base game (the cartridge dump, or the game's own `.nsp`) as the
game, and add the update below it.

**"This game dump does not match what Homeport expected."** The dump may be
incomplete, or the update may belong to another game or region. Dump it
again from your console. Big files copied between drives can get
damaged: if it keeps failing, copy the dump again from where you first
saved it.

**"Homeport doesn't prepare this game."** It isn't supported yet (or your
files are another version). Ask for it in #game-requests on Discord, or
give it a thumbs-up there if someone already has; #supported-games lists
every game Homeport can prepare and the update each one needs.

**Changed the update or DLC?** That always means preparing the game again.

## Prepare game fails or takes long

**How long it takes.** The first time, 10 to 30 minutes for most games on
a PC. Big games take longer: Smash about two hours on a fast PC. On a
Steam Deck big games take hours (see [steam-deck.md](steam-deck.md)).

**It seems stuck at the end.** The last files are often the biggest. The
compiler can work on one file for many minutes while the count stands
still. After 5 minutes on one file Homeport switches it to lighter
optimisation, so it always finishes. The log saying "lighter
optimisation" is normal. "waiting for memory" is also normal: Homeport
waits for free memory before starting another compiler, so your PC
doesn't freeze.

**It stopped part way** (sleep, power, closing the window, an error): press
**Prepare game** again. Files already compiled are kept, so it carries on
instead of starting over.

**"Homeport ran out of room."** Free some disk space on the drive that
holds the games folder and press **Prepare game** again. Homeport checks
the space before it starts and says how much it needs. As a rough guide,
a game needs a little more than the size of its dump, plus space while
compiling.

**"Homeport ran out of memory."** Close other big programs (browsers,
other games) and try again. 16 GB of memory is the minimum we suggest.

**"Homeport could not find the tools it needs to build the game."** See
[C++ Build Tools](#c-build-tools-windows) below. On a Steam Deck, see
[Steam Deck and Game Mode](#steam-deck-and-game-mode).

**"Homeport could not finish building the game."** Press **Prepare game**
again, and check there is plenty of free disk space. If it fails again,
update Homeport and send us a report.

**Prepare several games at once:** tick them in **Prepare several games** and
let them run overnight. A game that can't be prepared is skipped, with the
reason.

## C++ Build Tools (Windows)

Homeport turns the game into C code and compiles it. On Windows that needs
Microsoft's free C++ Build Tools.

- The first time you press **Prepare game**, Homeport installs them if
  they're missing. Windows asks whether to allow it: choose **Yes**.
- If you said No, or the install was interrupted, press **Prepare game**
  again and allow it.
- If it still fails, install them yourself:
  [Visual Studio Build Tools](https://visualstudio.microsoft.com/visual-cpp-build-tools/),
  with **Desktop development with C++** ticked. Then press **Prepare game**
  again.
- Optional: LLVM (clang) compiles faster. Install it with
  `winget install LLVM.LLVM`; Homeport uses it when it finds it.

## Stutter, pop-in and slow frames

**The first minutes stutter.** The graphics card has to build a game's
drawing programs (shaders and pipelines) before it can use them. Homeport
translates the shaders it finds in the game's files when it prepares the
game (and the versions of them the game's drawing needs), and for the
games where it has a list of the pipelines from our own play it has your
graphics driver build them there and then (from 0.4.1: "Building the
graphics pipelines"), so a first play doesn't stop to wait for them. What
isn't ready is built in the background while you play and kept. If a game
still stutters or things appear late on a first play, please report it
(the game, the place, PC or Steam Deck): that's a bug we want to fix.

**A game prepared with an older Homeport** gets the newer shader step by
itself: the next time you press Play (or start it from Steam), Homeport
first shows "Getting the graphics ready for a smooth first play (once)"
for a minute or two, then the game starts. From Steam that's a small
window; **Skip for now** starts the game at once, and the rest is done the
next time. Nothing else is prepared again.

**Get other players' shaders** (from 0.4.0). **Share shader caches with
other players** is on by default: a game starts with the shaders other
players built for the same game and version, so new areas stutter less the
first time. Only the game's build id and shader pipeline lists are shared:
no saves, no game files, no names. To turn it off, untick it on the setup
page (or **Menu > Shader sharing** in full screen); it stays off. Without
internet, games start and play as usual.

**Update your graphics driver.** Newer drivers are needed for the
background building that stops pop-in. Older drivers work, but with more
pop-in.

**The game runs at 30.** Most games were made for 30 or 60 fps and
Homeport runs them at that speed. Higher frame rates need work for each
game.

**It's slower than the list says.**

- Open the game's menu (**F1**, or **−** and **+** together on a
  controller) and look at **Performance**. It shows where the time goes.
- If the graphics card is busy, lower **Resolution** under **Graphics**.
- Close other programs that keep the processor busy. Some games (Mario
  Golf, for example) slow down a lot when the processor is shared.

## Controllers

- **Buttons feel swapped.** In the game's menu, **Controllers** > your pad
  > **Layout**. Xbox and PlayStation pads use the labels printed on them (A
  is the bottom button); Nintendo pads keep the Switch positions.
- **Remap buttons** under **Controllers** in the game's menu. Keyboard keys
  can be rebound too.
- **Which controller is which player** is set under **Controllers**. When a
  game asks for players, a **Connect controllers** screen opens: each
  player presses a button, in order.
- **Keyboard and mouse.** WASD moves, L/K/I/J are A/B/X/Y, Enter is +.
  Click the game to use the mouse as the camera stick; Esc lets go.
- **Motion controls.** Where a game needs you to tilt the controller, we
  give it a stick instead (Paper Mario's 1,000-Fold Arms use the right
  stick). In Skyward Sword HD, turn "Use Motion Controls
  for Aiming" Off in the game's Options.
- **On a Steam Deck**, Steam Input shows the Deck's controls to the game as
  an Xbox controller.

## Steam Deck and Game Mode

Read [steam-deck.md](steam-deck.md) first. The common problems:

- **A compiler or `string.h` error while preparing.** Make sure the Deck is
  online and press **Prepare game** again. Homeport sets up its own
  compiler box the first time (about 5 minutes, a 300 MB download). It is
  needed with **Compile on: My PC** too. If the setup keeps failing, the
  guide says how to make the box by hand.
- **Preparing stops overnight.** The Deck went to sleep. Keep it plugged in
  and stop it from sleeping (the guide says how), then press **Prepare
  game** again: it carries on where it stopped.
- **The game isn't in my Steam library** after **Add to Steam**: restart
  Steam (Steam button > Power > Restart Steam). It's under Non-Steam.
- **The picture is blurry or slow in Game Mode.** Leave Steam's **Game
  Resolution** setting on **Default**. A higher setting makes the game
  draw for a bigger screen than the Deck's.
- **The game closes a few seconds after Play.** Update Homeport: this was a
  Wayland problem fixed in 0.3.1.
- **Can't reach something with the controller** in Homeport itself in
  Game Mode: press B to close any message on top first. If
  a screen still gets stuck, tell us which one in #help.
- **A game prepared on Windows doesn't run on the Deck.** It can't: prepare
  it again on the Deck (or let your PC compile for it). Saves, keys and the
  game dump carry over.

## The game stops or won't start

- **The window is black or closes.** Homeport shows the last lines of the
  log. **Show log** has everything. Update your graphics driver.
- **"The game reached a part Homeport had not prepared yet."** Press
  **Prepare game** again, then go back to the same place. Homeport learned
  about that part while you played.
- **A game stopped working after a Homeport update.** Choose **More >
  Homeport version** and pick the version it last worked with. Homeport
  also offers this after a crash. Your other games keep updating. Please
  report the problem so we can fix it.
- **A game asks to go online** (Kirby, Civilization VII and others): say
  no or skip it. Nintendo's and publishers' online services aren't
  available. See [compatibility.md](compatibility.md) for each game.
- **A game broke after adding a mod.** Open **Advanced** on its page and
  untick the mod. File mods are gone the next time the game starts; for a
  code patch, press **Prepare game** again. Please test without mods
  before reporting a problem, and say which mods you use if you do.
- **A game asks for Prepare again** after a Prepare was cancelled, failed,
  or Homeport closed during it. That's on purpose: a half-done Prepare
  could play old code with new files. Press **Prepare game**; it carries
  on.
- **"Homeport couldn't update … nothing was changed".** A file was in use (often a game
  still running). Close your games and update again.
- **Homeport won't start after an update.** In Homeport's folder, rename
  `swrc-gui.old` (Windows: `swrc-gui.exe.old`) back to `swrc-gui`
  (`swrc-gui.exe`), then start Homeport: it finishes or undoes the update
  by itself. This only happens if the PC or Steam Deck loses power, or
  Homeport is killed, in the middle of an update.
- **Homeport crashed while a game was running.** The game goes on. Close it
  before you start it again, so two copies don't write the same save.
- **Opening Homeport again only shows the window that's already open.**
  Only one Homeport runs at a time, so two can't change the same game.

## Saves and backups

**Where saves are.** Each game has its own folder in your games folder:

- `save/` and `saves/`: your saves.
- `save_backups/`: every copy Homeport replaced. Nothing is thrown away.

**Bring a save from your Switch or an emulator.** Step 4 in Homeport,
**Your save**: **Find automatically** looks in Ryujinx and yuzu-family
emulators. For a Switch save, export it with JKSV or Checkpoint and
**Browse…** to that folder. Your current save is backed up first.

**Manage saves.** Right-click the game > **Saves…** to rename, copy or
remove them.

**Get an older save back.** In **Saves…**, press **Restore a backup…**
(with a controller: More on a save, then **Restore a backup…**).
Homeport copies a save before each session, before sync or an import
replaces it, and when you remove it. A backup comes back as a new save
beside the others, so nothing you have now is replaced.

**Back up a game.** A prepared game's folder is complete. Copy it anywhere,
and bring it back later with **Add a prepared game…** (under "Where to keep
your games"), with no preparing again. Tick **Keep Homeport's settings in
its own folder** to keep your settings, profiles and controls beside
Homeport too; then backing up Homeport's folder backs up everything. After
moving games, press **Add to Steam** again.

**Saves on two computers.** Linked computers sync saves by themselves on
the same Wi-Fi. A save played on both since they last matched is kept as
two, so nothing is lost. The same goes for a game you left open on one
while you played on the other. Look for **up to date on both** before you
take the Deck out. Away from home, see
[away-from-home.md](away-from-home.md).

**Update Homeport on all your computers.** Homeport 0.4.3 and older don't
note enough about a save for a newer one to be sure. Until all have 0.4.4
or newer, close a game on one computer before you play it on another: if
it was open on both, the one closed last can replace the other's progress.
You may also see a save twice where one would do; remove the one you
don't need. If progress is missing, look under **Restore a backup…** on
the computer you played it on.

**A save hasn't come over yet.** With a sync folder (Syncthing, a cloud
drive), Homeport only takes a save once all its files have arrived. If it
waits, let the sync folder finish copying. Your save stays as it was until
the new copy is complete, so a cut connection or a full disk never leaves
half a save. Before each play Homeport also keeps a copy of the save (the
last five different ones) in `save_backups/`.

## Where the logs are

In the game's own folder (inside your games folder):

| File | What it is |
|---|---|
| `prepare.log` | Everything Prepare game did, for the last Prepare. |
| `last_run.log` | The last time the game was played from Steam or a shortcut. |
| `crash_reports/` | A report for each time the game stopped with an error. The first line says which Homeport build. |

If Homeport itself closed unexpectedly, `homeport_crash.log` is in
Homeport's settings folder: `%APPDATA%\swrc` on Windows, `~/.config/swrc`
on Linux, or the `settings` folder beside Homeport if you ticked **Keep
Homeport's settings in its own folder**.

## Sending us a report

The easiest way: **More > Report a problem…** on the game, then **Make
the report**. It packs one zip with what we need: your note, Homeport's version, your system and
graphics card, the game's version, the last logs and crash reports. Your
save only goes in if you tick the box for it (it shows your character's
names, and reports are public). Keys and game files are never included,
and your user folder's name is cut out of every path.

Even better: while you play, when something looks wrong, press **F9** (or
open the game's menu and choose **Report a problem here**). It keeps the
picture and your save at that moment, so we can see it ourselves. Then
make the report from Homeport later.

Nothing is sent by itself. **Open the report page** opens #error-reports:
make a new post there (one post per problem) and attach the zip. You can
also attach it to a
[GitHub issue](https://github.com/maplerouteadmin-dev/homeport/issues/new/choose).
Both are public.
Say which game, which update, PC or Steam Deck, and what you did just
before.
