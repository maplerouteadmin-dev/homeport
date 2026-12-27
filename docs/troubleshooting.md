# Troubleshooting

The problems players run into most, and what to do about them. If yours
isn't here, ask in #help on [Discord](https://discord.gg/J3yEhxJBUa) or
[report it](https://github.com/maplerouteadmin-dev/homeport/issues/new/choose).

When something goes wrong, Homeport says what happened, **why** (with the
numbers it has: the version you have and the one needed, how much memory
or disk space there was, which file), and numbered steps for your system
(Windows, Linux or Steam Deck). Each message has a section below with the
same steps. When Homeport doesn't know why, it says so instead of
guessing, and asks for the log.

- **Copy details** copies what happened, why, the steps shown and
  Homeport's version. Paste it in #help on Discord when you ask.
- **Send the log** (with game stats on) sends the end of the log privately
  to the Homeport team, after you have read it. Names, folders and
  addresses are taken out first.
- **Report error** copies the details and opens the #error-reports forum:
  make a new post there and paste it in. Posts there are public, so check
  pictures and logs for anything personal before you post.
- **Open the guide** opens this page at the message's section.

Game and system details are only added if you tick the box for them.

**Ask for help** when the steps didn't fix it, when the message says it is
a problem in Homeport ("this is a bug in Homeport"), or when Homeport says
it doesn't know why: those are the ones we need the log for.

- [Keys and fonts](#keys-and-fonts)
- [The wrong game file or update](#the-wrong-game-file-or-update)
  ([can't be opened](#the-game-file-cant-be-opened),
  [damaged or mismatched](#damaged-or-mismatched-dump))
- [Prepare game fails or takes long](#prepare-game-fails-or-takes-long)
  ([not enough space](#not-enough-space), [out of memory](#out-of-memory),
  [no write access](#no-write-access), [the build step](#the-build-step-fails),
  [Homeport crashed or closed](#homeport-crashed-or-closed))
- [C++ Build Tools (Windows)](#c-build-tools-windows)
- [Stutter, pop-in and slow frames](#stutter-pop-in-and-slow-frames)
- [Controllers](#controllers)
- [Steam Deck and Game Mode](#steam-deck-and-game-mode)
- [The game stops or won't start](#the-game-stops-or-wont-start)
- [Saves and backups](#saves-and-backups)
- [Where the logs are](#where-the-logs-are)
- [Sending us a report](#sending-us-a-report)

## Keys and fonts

### No prod.keys

**"Homeport needs your console's keys first."** Click **Browse…** and pick
your `prod.keys`. It must be dumped from your own console (for example
with Lockpick_RCM). Homeport does not include keys and never downloads
them.

**"Homeport couldn't open the game with your keys."** The message says
which key generation the game needs and which your `prod.keys` has (for
example "needs keys of generation 0x12, and your prod.keys has them up to
0x10"). Your keys are older than the game or its update:

1. Update your Switch's system software, then dump the keys again with
   Lockpick_RCM.
2. Choose the new `prod.keys` in Homeport's Keys step.
3. Press **Prepare game** again.

**eShop games** also need `title.keys` ("its title key isn't in your
keys"). Lockpick_RCM writes it next to `prod.keys`, from the console that
has the game. Choose it under **Troubleshooting tools**.

### Console fonts

Games need the console's fonts, which come from its firmware.

**"Homeport couldn't find your console's firmware to take the fonts
from."** Install your console's firmware in Ryujinx or a yuzu-family
emulator, where Homeport finds it, or choose the firmware folder (or a
folder of `.bfttf` fonts) under **Troubleshooting tools**. If the folder
holds the firmware as a `.zip`, unzip it first.

**"Your keys are older than your console firmware."** The firmware's font
files need newer keys than your `prod.keys` has (the message says how many
of its files). Installing the firmware again won't help: dump the keys
again from the same Switch after its last system update, choose them, and
press **Prepare game** again.

**"Homeport found console firmware, but no fonts in it."** Only part of the
firmware is there. Install the whole firmware again, or choose a folder of
`.bfttf` fonts.

**"Homeport isn't allowed to open your console firmware's files."** They
belong to another user (an emulator once run as administrator or root), or
a Flatpak or Snap sandbox hides them. On Linux give your user read access
(`sudo chown -R $USER` on the emulator's firmware folder); on Windows copy
the firmware folder to a folder of your own and choose the copy.

**"Homeport couldn't read the fonts in your console firmware."** A file is
damaged, or new to us. Install the firmware again; if it happens again,
send us the log.

## The wrong game file or update

Homeport only prepares the versions listed in
[compatibility.md](compatibility.md). Each game's converted code is made
for one build of it.

**"Homeport doesn't prepare this version of the game."** The message says
what it needs and what you have ("It needs update 1.2.0; your files are
update 1.1.0"). Pressing **Prepare game** again with the same files gives
the same answer.

1. Update the game on your Switch to the version named, then dump that
   update (an `.nsp`) from your console.
2. Add the update file below the game (under Updates and DLC), and remove
   any other update there.
3. Press **Prepare game** again.

A newer update than the one listed won't work either, until Homeport
supports it: keep a dump of the supported update for Homeport.

**"Your game files aren't the build Homeport supports."** The version
number is right, but the code is different: the files are damaged or
changed (a mod or patch applied to the dump). Dump the game and update
again, unchanged.

**"is an update, not the base game."** You picked the update as the game.
Pick the base game (the cartridge dump, or the game's own `.nsp`) as the
game, and add the update below it.

**"One of the chosen files isn't what it was chosen as."** An update or DLC
of another game is in the list, or a file isn't an `.nsp`/`.xci` dump.
Compressed `.nsz`/`.xcz` files and `.zip`/`.rar` archives must be unpacked
to `.nsp` or `.xci` first.

**"Homeport doesn't support this game yet."** Ask for it in #game-requests
on Discord, or give it a thumbs-up there if someone already has;
#supported-games lists every game Homeport can prepare and the update each
one needs. Preparing again won't change it: a Homeport update has to add
the game.

### The game file can't be opened

**"Homeport couldn't open the game's file."** The message names the file.
It was moved or renamed, or it is on a drive, SD card or network share
that isn't connected (or has another drive letter now). Connect it, or
choose the file again (and its updates and DLC), then press **Prepare
game** again.

### Damaged or mismatched dump

**"The game's files are damaged or don't belong together."** Homeport
checks every block of the game against the checksums stored in the dump
itself, and the message says where the first difference is. Most often:

- the dump was damaged on the way (an interrupted copy or download, a
  failing drive or SD card; big files copied between drives can get
  damaged), or
- the update is from another release of the game (another region or
  revision) than the base game.

With an update, Homeport also says which file the bad block comes from:
the update's own data (copy or dump the update again; the base game is
fine), or data the update takes from the base game. There it checks the
base game against its own checksums too: if those fail, the base game file
is damaged (copy or dump it again; the update is fine); if they match, the
base game is another release than the one the update was made for.

What to do:

1. Check that the base game and the update were dumped from the same
   console and the same game card or eShop copy.
2. Copy the dump again from where you first saved it, or dump it again.
3. Press **Prepare game** again.
4. If the same files play in an emulator and this still happens, the
   problem is probably ours: send us the log.

**"The file ends before its own contents say it should."** The copy or
download didn't finish: copy it again.

**"The drive couldn't read part of a file."** The system reported a read
(CRC or input/output) error: the drive or card is failing. Check the drive
(Windows: right-click it > Properties > Tools > Check; Linux: the Disks app
or `smartctl`), and copy the dump to a healthy drive.

**"Homeport couldn't read this game dump."** The message says what Homeport
found. Copy or dump it again; if the same files play in an emulator, send
us the log.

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

### Not enough space

**"There isn't enough free space to prepare this game."** Homeport checks
before it writes anything and says how much the game needs, how much the
drive has, and how much more to free ("needs about 40.2 GB on D:, and D:
has 12.0 GB free: 28.2 GB more is needed").

1. Free up that much: on Windows, Settings > System > Storage shows what
   uses it (Temporary files and Cleanup recommendations are safe to
   clear); on Linux, your file manager or `df -h`; on a Steam Deck,
   Steam > Settings > Storage.
2. Or choose a games folder on a drive with more room.
3. Press **Prepare game** again.

**"The drive filled up while Homeport was preparing the game."** Something
else used the space after the check (a download, another game, a
recording). Keep about 10 GB more free than Homeport asked for, then press
**Prepare game** again: it carries on.

### Out of memory

**"Homeport ran out of memory and had to stop."** The message says how
much memory the computer has, how much the step used and how little was
free (on Linux, "signal 9 (killed)" is the system's out-of-memory guard).

Homeport tries hard not to get here. While it compiles, it starts a file
only when there is memory for it; if memory fills up anyway, it stops the
compiler it started last, builds that file later, and goes on with fewer
at once. A compiler the system killed is run again on its own. If the
Build step still fails for memory, Homeport runs it again by itself, up
to twice ("Building again with fewer files at once"). You see this
message only when all of that wasn't enough, which means something else
on the computer holds most of the memory, or the computer has too little
for this game.

1. Close other programs while Homeport prepares, above all web browsers,
   other games and launchers.
2. Give the system room to spare:
   - **Windows:** Settings > System > About > Advanced system settings >
     Performance: Settings > Advanced > Virtual memory > Change: tick
     "Automatically manage paging file size", on a drive with 20 GB or more
     free.
   - **Linux:** add swap (16 GB helps on a 16 GB computer); see your
     distribution's guide to a swap file. `free -h` shows what you have.
   - **Steam Deck:** prepare with no game open. SteamOS's swap file is
     small; a bigger one (8 to 16 GB) helps big games
     (see [steam-deck.md](steam-deck.md)).
3. Press **Prepare game** again: the parts already done are kept.

16 GB of memory is the minimum we suggest; on less, big games can fail
every time. If Linux killed the step but memory didn't look full,
Homeport says so: then something else may have stopped it, and we'd like
the log.

### No write access

**"Homeport couldn't write the game's files."** Homeport isn't allowed to
write in the games folder, or the drive is read-only.

- **Windows:** choose a games folder in your own user folder or on another
  drive (not in Program Files). If Windows Security's Controlled folder
  access is on, allow `swrc.exe` and `swrc-gui.exe` (Virus & threat
  protection > Ransomware protection).
- **Linux:** choose a folder you own. A Windows (NTFS) drive often mounts
  read-only after Windows didn't shut down fully: start Windows and shut it
  down (not restart). Homeport from Flatpak or Snap can only write where
  it is allowed to.
- **Steam Deck:** a read-only SD card may be failing; choose a folder on the
  internal drive.

### The build step fails

**"Homeport couldn't find or set up the C compiler it needs."** See
[C++ Build Tools](#c-build-tools-windows) below. On Linux, Homeport sets up its own compiler when none is
installed (it needs the internet once); or install clang
(`sudo apt install clang`, `sudo dnf install clang` or `sudo pacman -S
clang`). On a Steam Deck, see
[Steam Deck and Game Mode](#steam-deck-and-game-mode).

**"The C compiler crashed while building the game."** The compiler itself
stopped (often when memory runs low). Close other programs and press
**Prepare game** again: the files already built are kept. If it crashes on
the same file again, send us the log; it names the file.

**"Homeport couldn't finish building the game."** The compiler or linker
stopped and Homeport doesn't know of a cause you can fix. Press **Prepare
game** again once, check there are 10 GB or more free, and if it fails at
the same place again, send us the log.

### Homeport crashed or closed

**"Homeport crashed during the … step."** Homeport's own program stopped:
a bug in Homeport, not something you did. Press **Prepare game** again once
(some crashes don't come back), update Homeport if a newer version is
offered, and send us the log if it happens again.

**"… was stopped from outside Homeport."** Task Manager, signing out, a
restart for an update or a security program ended it. Press **Prepare
game** again; on Windows, look in Windows Security > Protection history in
case `swrc.exe` or a compiler was blocked.

**"Homeport closed unexpectedly last time, while preparing …."** Homeport's
window itself closed during a Prepare. At the next start it says what it
found out:

- **its window ran out of memory**, or **Windows reported that memory ran
  low** (with the programs that used the most), or **Linux's
  out-of-memory guard ended it**: follow [Out of memory](#out-of-memory);
- **the computer started again** (a restart, an update or a power cut):
  keep it plugged in and awake, and on Windows set active hours or pause
  updates while a big game prepares;
- **an error of its own**: a bug, please send us the log;
- **Homeport doesn't know why**: memory looked fine and nothing was noted.
  Press **Prepare game** again, and send us the log if it happens again.

**"Homeport couldn't finish …, and doesn't know why."** Homeport didn't
recognise what stopped it, so it won't guess. Press **Prepare game** again
once; if it stops at the same place again, send us the log.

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
- Homeport also sets up its own fast compiler, LLVM's clang (once, a
  280 MB download, about 200 MB in `%LOCALAPPDATA%\Homeport\tools`; no
  prompt). It builds games several times faster than Microsoft's compiler.
  There's nothing to install yourself; if it can't be set up (no internet),
  Homeport builds with Microsoft's compiler and tries again next Prepare.
- "Visual Studio Installer is already running": an earlier Prepare's
  install goes on after that Prepare stops. Homeport waits for it; if its
  window says it's done, close it.
- "Restart Windows to finish the Build Tools install": do that, then press
  **Prepare game** again.
- "The Build Tools are installed, but ... the Windows SDK they need is
  missing": open **Visual Studio Installer** (Start menu), press **Modify**
  on Build Tools (or your Visual Studio), choose **Individual components**,
  tick **MSVC ... x64/x86 build tools (Latest)** and the newest
  **Windows 11 SDK**, press **Modify**, then press **Prepare game** again.
  Installing again doesn't help here: the C++ part is there, the SDK isn't.
- "Couldn't download Microsoft's installer": the PC is offline, or a proxy,
  VPN or security program blocks downloads from Microsoft. The message
  says curl's reason.
- "The installer couldn't be started": a security program may have
  blocked it; restart Windows and check its blocked list.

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
  compiler box the first time (about 5 minutes, a 300 MB download), and
  when the box can't be made, its own small compiler (a 57 MB download).
  A compiler is needed with **Compile on: My PC** too. If it stops here
  again, send us the log; the guide also says how to make the box by
  hand.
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
- **"The game couldn't start its graphics"** or **"The graphics card stopped
  working"**: update your graphics driver (Windows: from NVIDIA, AMD or
  Intel's website, not only Windows Update; Linux: Mesa 24 or newer, or
  NVIDIA 550 or newer, and your distribution's Vulkan driver package;
  Steam Deck: update SteamOS). Homeport needs Vulkan 1.3.
- **"A file of the prepared game is missing."** Press **Prepare game**
  again: it puts back what is missing.
- **"The game crashed"**, **"The game stopped itself with an error"** or
  **"The game stopped responding"**: start it again (some crashes are
  one-offs). If it happens at the same place again, send us the log and say
  what you did just before. If the game played fine before a Homeport
  update, choose **More > Homeport version** and pick that version.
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
