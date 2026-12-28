# Homeport on Linux and the Steam Deck

Homeport and the game it prepares run natively on Linux (x86-64, Vulkan).
On a Steam Deck the game plays in Game Mode like any other Steam game.

## What's different from Windows

- Preparing a game compiles its converted code with a C compiler. SteamOS
  has none, so Homeport sets up a small **distrobox** compiler container
  for itself. It needs that box even when a linked PC does most of the
  compiling. Playing needs no compiler. When the box can't be made (no
  distrobox, Podman not working, or Homeport started by Steam inside one
  of its runtime containers), Homeport sets up its own small compiler
  instead: a 57 MB download, about 420 MB in
  `~/.local/share/homeport/tools`, nothing installed on the system.
- A game prepared on Windows (`game.dll`) can't run on Linux: prepare it
  again on Linux (`game.so`). Saves, keys and the game dump carry over.

## 1. Get Homeport

In Desktop Mode, download `homeport-<version>-linux.tar.gz` from the
releases page, right-click it and choose **Extract**. Then open Konsole:

```sh
cd ~/Downloads/homeport-linux
./swrc-gui
```

The programs are ready to run: no container or build step is needed.
(Building Homeport from its source code yourself is described at the end.)

## 2. Prepare the game

Choose your keys and your game, then **Prepare game**. On SteamOS, Homeport
creates its `homeport-build` Ubuntu 24.04 compiler box by itself the first
time it needs one. Allow about 5 minutes and roughly a 300 MB download (about
1 GB once installed); it needs an internet connection that first time.

Find
automatically also looks in `~/Emulation/roms/switch` (EmuDeck), on SD
cards and drives (`/run/media`), and in the Linux and Flatpak folders of
Ryujinx and the yuzu family (keys, game folders and saves).

If the box can't be made, Homeport sets up its own compiler by itself (see
above) and goes on; you don't need to do anything. To make the box by hand
all the same, open Konsole outside any container and run:

```sh
distrobox create --yes --name homeport-build --image docker.io/library/ubuntu:24.04
distrobox enter homeport-build -- sudo apt-get update
distrobox enter homeport-build -- sudo apt-get install -y clang build-essential
```

Then press **Prepare game** again.

### Preparing takes hours on a Deck: do it overnight

Preparing compiles the whole game, and the Deck's processor is much slower
than a desktop's, so big games take most of a night: Super Smash Bros. Ultimate took about 5½ hours for its main part on
a Deck, then several more for the rest. You only do this once per game
(and again after a game update or a new Homeport release that asks for it).

- **Keep the Deck plugged in.** A long compile drains the battery.
- **Stop the Deck from sleeping.** If it sleeps, the compile pauses until
  it wakes. Either:
  - start Homeport through `systemd-inhibit`, which keeps the Deck awake
    only while it's open. In Konsole, in the `homeport-linux` folder:

    ```sh
    systemd-inhibit --what=sleep:idle --why="Preparing a game" ./swrc-gui < /dev/null
    ```

    On Homeport 0.4.15 and earlier the `< /dev/null` is needed; from 0.4.16
    the command works either way.

  - or turn sleep off while plugged in. In Desktop Mode: System Settings >
    Power Management (Energy Saving), the **On AC Power** profile, untick
    suspending the session. Put it back afterwards if you like. (Game
    Mode's own sleep settings don't apply while you're in Desktop Mode.)
- The screen turning off is fine; only sleep stops the compile.
- **Leave room on the drive.** A big game's working folder can take
  tens of GB while preparing. Pick a working folder on the SD card if the
  internal drive is short of space.
- If preparing stops part way (sleep, power, closing the window), press
  **Prepare game** again: files already compiled are kept, so it carries
  on rather than starting over.

### Let your PC do the compiling

Have a Windows or Linux PC? It can compile for the Deck many times faster.
On the PC: install Homeport and prepare any game there once (that sets up
its compiler; a Linux PC needs clang installed), and link the two once (**Link another computer**, under save
sync). In that same window on the PC, switch on **Let linked computers
compile on this PC** (it's on already if you linked them before 0.4.4).
Then on the Deck, under **Prepare, then play**, set **Compile on**
to **My PC** before pressing **Prepare game**.

The Deck still converts the game and links the result (so it needs its
compiler box too, which Homeport sets up), but the big C files
go to the PC to be compiled, and come back over your network (the
same Wi-Fi; Homeport, or its save sync helper, must be running on the
PC). Only the two linked machines can use this: each message is checked
against the secret they made when you linked them, but not encrypted. If the PC can't be
reached, the Deck compiles by itself, as it would anyway.
While it builds, the Deck shows under the compile bar what the PC is
doing ("Waiting for your PC: 9 files queued there, 5 compiling"). The
Deck compiles a few small files itself; one that takes it too long goes
to the PC instead, so nothing is built with lighter optimisation because
the Deck was slow. With both on 0.4.10 or later, the Deck waits for the PC
as long as it answers; the time limit counts only the PC's own compiler
time, not the files waiting there.

You can also prepare the game on a Linux PC and copy the working folder to
the Deck.

## 3. Add to Steam and play in Game Mode

Press **Add to Steam** next to Play (or run `swrc-gui --add-to-steam`,
which uses the settings Homeport saved). Homeport adds the game to your
Steam library as a non-Steam game, under its own name, with library
artwork made from its icon (it keeps a backup, `shortcuts.vdf.bak`). With
your own free SteamGridDB API key (steamgriddb.com > Preferences > API, put
in Troubleshooting tools), the grid, hero, logo and icon come from
SteamGridDB instead; pictures you set in Steam yourself stay. Then
restart Steam (in Game Mode: Steam button > Power > Restart Steam). The game
is under Non-Steam in your library.

A portable copy of a game (Properties > Make a portable copy…) adds itself
the same way: run `./play.sh --add-to-steam` in a terminal in its folder
(Konsole, in Desktop Mode). The first time it asks for your SteamGridDB API
key: paste it, or press Enter to skip and get pictures made from the icon.
It checks the key with SteamGridDB (a wrong one: it says so and asks once
more) and keeps it in the copy's `homeport/settings/homeport.json`, so it
isn't asked again. `./play.sh --add-to-steam --key YOUR_KEY` gives it at
once. When you make the copy, **Bring my SteamGridDB key along** (shown when
a key is set; off unless you tick it) puts your key in the copy, so it asks
nothing; anyone with the copy can read the key. If that settings file is
broken, or has the key under another name, it says exactly what to fix. At
the end it says what it added, where the pictures came from, and that Steam
must be restarted to show it (switch to Game Mode, or Steam button > Power >
Restart Steam).

On a Deck the game starts in handheld mode (F1 > Graphics > Console
mode), and Screen shape keeps the picture 16:9 on the Deck's 16:10 screen
(or stretches it). Steam Input shows the Deck's
controls to the game as an Xbox controller.

## 4. Use Homeport in Game Mode

Since Homeport 0.4.0, Homeport itself works with just the
Deck's controls. To have it in Game Mode: in Desktop Mode open Steam,
choose **Games > Add a Non-Steam Game to My Library**, **Browse…** to
`swrc-gui` in your Homeport folder and add it. In Game Mode, start it from
your library like a game.

The D-pad or stick moves, A selects, B goes back or closes a message. On a
text box, press A to bring up Steam's keyboard. **Browse…** and **Add…**
open Homeport's own file list, since Steam's Game Mode can't show the
usual one: it lists your home folders, SD card and USB drives; A opens a
folder and **Use this folder** picks it. You can tick several updates and
DLC at once. Buttons that would open a web page (Report a problem,
Discord) show the address instead, to type on your phone. A new Homeport
version shows on the home screen.

## Troubleshooting

More in [troubleshooting.md](troubleshooting.md); how each game runs on a
Deck is in [compatibility.md](compatibility.md).

- A compiler or `string.h` error: press **Prepare game** again after checking
  the Deck is online; Homeport sets up its compiler box by itself. If that
  fails, use the manual fallback above. A linked PC doesn't replace the box.
- The game isn't in the library: restart Steam. Steam reads its non-Steam
  games only when it starts.
- Played from Steam, the game's log is `last_run.log` in the working
  folder (a crash adds `swrc: host crash in ...` with a guest backtrace).
  Played from Homeport, a crash is also saved in `crash_reports/`.

## Building Homeport from source (optional)

Only needed if you want to build Homeport yourself instead of using the
download. In a checkout of the source code, in Konsole:

```sh
distrobox create --name homeport --image ubuntu:24.04
distrobox enter homeport
sudo apt update
sudo apt install -y build-essential clang pkg-config libudev-dev libasound2-dev curl git
curl --proto '=https' -sSf https://sh.rustup.rs | sh -s -- -y
. ~/.cargo/env
# .NET 10 SDK (for the shader translator), in a folder of its own:
curl --proto '=https' -sSfL https://dot.net/v1/dotnet-install.sh | bash -s -- --channel 10.0 --install-dir ~/.local/share/homeport-dotnet
DOTNET=~/.local/share/homeport-dotnet/dotnet sh tools/build_linux.sh
```

This writes `dist/homeport-linux/` (`swrc-gui`, `swrc`, `swrc_xlate`).
Preparing a game uses clang when it's installed (faster game code than
gcc's in our tests on Windows); set `CC=gcc` to use gcc.
Ubuntu 24.04 is older than SteamOS, so the programs also run outside the
container.
