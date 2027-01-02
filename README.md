# ⚓ Homeport

**At home on PC. On the go on Steam Deck.**

Homeport turns a game you dumped from your own Nintendo Switch into a native
PC program. It isn't an emulator: the game's code is translated once into
real PC code. It then runs like any other PC game, with higher resolutions,
your own controller and settings, and steady frame pacing, on Windows and
on a Steam Deck. Link the two and your saves follow you between them.

Questions, or a game you'd like to see next?
**[Join the Homeport Discord](https://discord.gg/J3yEhxJBUa)**, or read
the [FAQ](docs/faq.md).

> Homeport contains no keys, firmware or game data, and it never downloads
> any. Use only files dumped from your own console and your own cartridges
> or account.

---

## What you need

| | |
|---|---|
| **Your keys** | `prod.keys`, dumped from your own console (Lockpick_RCM). `title.keys` too, if your game came from the eShop. |
| **Your game** | Your own dump of it: an `.xci` from your cartridge, or an `.nsp` from your account (nxdumptool). Add any updates and DLC you want, each dumped as its own `.nsp` from your console; a cartridge dump that carries its update is used as is. |
| **Console firmware** | For the console's fonts. If you have ever installed firmware in Ryujinx or a yuzu-family emulator, Homeport finds it there. |
| **A PC** | Windows 10 or 11, a Vulkan GPU (any GeForce/Radeon from the last ~8 years), 16 GB RAM, about 20 GB of free disk. Or Linux, including a Steam Deck: see [docs/steam-deck.md](docs/steam-deck.md). |
| **Build tools** | None to install yourself: the first time you press Prepare game, Homeport installs Microsoft's free C++ Build Tools if they're missing (Windows asks you to allow it), and sets up its own fast compiler (LLVM's clang, a 280 MB download, no prompt), or on a Steam Deck sets up its own compiler. |

## Getting started

Open **Homeport** (`swrc-gui.exe`). The games Homeport supports are listed
on the left, grey until you set them up. Fill in the steps on the right:

1. **Your keys.** Click **Find automatically**. Homeport checks the folders
   emulators and dumping tools use and says where it found them (and the
   console fonts). Or **Browse…** to your `prod.keys`.
2. **Your game.** Click **Find automatically**. Homeport searches your
   emulators' game folders, Downloads, Desktop, Documents and Games, and
   lists every `.nsp` and `.xci` it finds. Click yours, or **Browse…**. It
   recognises matching updates and DLC from the contents of their `.nsp`
   files and adds them below the game; use **Add…** for any others. The game
   appears in the list on the left with its own picture.
3. **Where to keep your games.** One folder; each game gets its own inside.
4. **Your save (optional).** Carry on from your Switch or an emulator:
   **Find automatically** looks in Ryujinx and yuzu-family emulators; for
   your Switch's save, export it with JKSV or Checkpoint and **Browse…** to
   that folder. Your current save is backed up first.

Click **Prepare game**. Homeport extracts the game, takes the console
fonts, prepares the game's shaders, translates its code and builds it. The
first time takes 10 to 30 minutes; the progress bar says what it's doing.
When it's done, the game lights up on the left: click it to play, or press
**▶ Play**.

## Playing

- **Who's playing?** Each player has a profile (name and colour), the same
  in every game and on your linked computers (edit them under **Profiles**
  in Homeport). When there are several, or in a game several people play
  on one console (Animal Crossing), the game starts by asking who's
  playing, with **Add a profile**; then it shows that profile's saves.
- **Choose a save.** Every start shows your saves: a picture of where you
  were, when the game last saved, when and where it was last played, play
  time. Continue one, or start a **New save**. (Rename, copy or remove
  saves: right-click the game > **Saves…**.) Continuing a save goes
  straight into it after the title.
- **The menu.** Press **F1**, or **− and +** together on a controller. The
  D-pad or stick moves, A chooses, B goes back, LB/RB change page:
  - **Game**: resume, or quit the game.
  - **Controllers**: which controller is which player, layout and
    remapping; the game's button prompts match your pad. Keyboard keys can
    be rebound (WASD moves, L/K/I/J are A/B/X/Y, Enter is +; click the
    game to use the mouse as the camera stick, Esc lets go).
  - **Graphics**: resolution (shown as the real picture size), anisotropic
    filtering, screen shape (bars or stretch on ultrawide and 16:10),
    FSR 1 upscaling, full screen (F11 too).
  - **Performance**: frame-time graph and figures; **Stats** puts them in
    the title bar or on screen.
  - **Debug**: a screenshot, or a diagnostics report for a bug report.
- **Typing.** When the game asks for text, the console's keyboard opens at
  the bottom of the screen; type on your keyboard or pick keys with the
  controller.
- **Steam and the desktop.** **Add to Steam** puts the game in your Steam
  library (Big Picture, or a Steam Deck's Game Mode) with its own name and
  artwork (from SteamGridDB if you put your own free API key in
  Troubleshooting tools; else made from the game's icon); **Desktop
  shortcut** makes a shortcut with the game's icon. Both start the game
  the same way as Homeport.
- **A portable copy.** **Properties > Make a portable copy…** makes one
  folder that plays the game without Homeport installed (`Play.bat`, or
  `play.sh` on Linux), with its own saves inside it.

## Your saves on two computers

Play on a PC and a Steam Deck? Link them once: **Link another computer**
under the game list, **Show a code** on one, type its 8 numbers on the
other (linking needs Homeport 0.4.4 or newer on both; computers linked
before stay linked). From then on, whenever both are on the same Wi-Fi, saves sync by themselves
(before and after play, and every two minutes in the background), and
Homeport's window says whether they're **up to date on both**: worth a
look before you take the Deck out. Away from home they sync over a VPN
such as Tailscale, once it's on both computers (see
[docs/away-from-home.md](docs/away-from-home.md)). Nothing
is ever overwritten or deleted: a newer copy replaces an older one after
backing it up, a save played on both since they last matched is kept as
two, removing a save only removes it on that computer, and the picker
says when each save last synced. Without linking, saves can also go
through any shared folder (Syncthing, OneDrive, Dropbox).

Update Homeport on both. If it shows **Link again for a safer connection**
beside a linked computer, link the two again with a new code; until then
they go on syncing.

### Let your PC prepare games for your Steam Deck

Preparing a game compiles it, and a Steam Deck is slow at that: a big game
takes hours there (Smash most of a night). With the two linked, the PC
can do the compiling instead:

1. On the PC, prepare any game once (that sets up Homeport's compiler; a
   Linux PC needs clang installed) and keep Homeport, or its save sync
   helper, running.
2. On the Deck, under **Prepare, then play**, set **Compile on** to
   **My PC**, then **Prepare game**.

The Deck converts the game, sends the code to the PC to compile, and
links what comes back; Super Mario Odyssey's took under three minutes
this way. If the PC isn't reachable, the Deck compiles by itself. Only
your two linked computers take part. Preparing on the Deck alone works
too: leave it plugged in overnight and stop it from sleeping (see
[docs/steam-deck.md](docs/steam-deck.md)).

## Online with friends (experimental)

Some games' online modes work without Nintendo's servers: one of you hosts
a small server from Homeport, the others join it. Tried so far: Animal
Crossing visits with a Dodo Code, Smash's Quickplay and Battle Arenas.

1. One player picks **Play online with friends** > **Host for friends**.
2. Friends on the same Wi-Fi see that computer there and press **Join**.
   Friends in other homes paste the invite the host sends them. The invite
   lets its holder in: send it only to people you want to play with.
3. Start the same game, with the same update, and play online as usual.
   If two of you can't play together, make a new profile on one side
   (**Profiles**).

For friends in other homes, everyone uses one VPN (the easy way), or the
host forwards some ports on their router. This has been tested with
simulated routers only, not yet between two real homes:
[docs/away-from-home.md](docs/away-from-home.md) has the ports, when it
can't work, and a test to do with a phone hotspot.

## Compatible games

Homeport converts each game's own code, so every game needs testing. This
list is kept up to date as games are tried.
[docs/compatibility.md](docs/compatibility.md) has the same games one by
one: the version each needs, how it runs on a PC and on a Steam Deck, and
known issues.

**Homeport only prepares the games in this list, at the versions in the
Version column.** Each game's converted code is made for one build of it,
so another update would stop a moment after you press Play. If your files
are another version, Prepare game says which update to add. Games you
prepared with an earlier Homeport keep playing. Want a game that isn't here?
Ask for it in #game-requests on our Discord, or give it a thumbs-up there
if someone already has; #supported-games lists every game Homeport can
prepare and the update each one needs.

**Testers wanted!** The games marked 🟡 **In progress** start and run. They
just haven't been played far enough yet to call them playable: we know of
nothing that stops you from finishing them, but nobody has tried. If you own
one, play it and
[tell us how it went](https://github.com/maplerouteadmin-dev/homeport/issues/new/choose):
how far you got, on what computer, and anything that looked or sounded
wrong. "Ten hours in, no problems" helps just as much as a bug.

| Game | Title ID | Version | Status | Notes |
|---|---|---|---|---|
| Pokémon Shield | `01008DB008C2C000` | 1.0.0 (base), 1.3.2 with The Isle of Armor and The Crown Tundra | ✅ Playable | Steady 30 fps on Windows and a Steam Deck; tested through Postwick, the Slumbering Weald, wild and trainer battles, menus, saving; a two-hour soak test passes. Resolution up to 6K. |
| Animal Crossing: New Horizons | `01006F8002326000` | 1.0.0 (base), 2.0.6, 3.0.3 | ✅ Playable | Steady 30 fps on Windows and a Steam Deck (handheld, 720p); tested from the opening and the character creator through the first day on the island: the tent, Resident Services, the phone, the campfire, saving. With the 3.0.3 update: the opening, the island and its sound. |
| The Legend of Zelda: Link's Awakening | `01006BB00C6F0000` | 1.0.0 (base), 1.1.0 | 🟡 In progress | Runs at 60 fps on Windows and a Steam Deck; the opening movie, the title (press L+R), file select, name entry and Marin's house. The long-session crash has LAS Recomp's fix (a 40,000-frame run passes); longer runs and the rest of the island are still being tested. |
| Super Mario Odyssey | `0100000000010000` | 1.0.0 (base), 1.3.0 | 🟡 In progress | 60 fps on Windows and a Steam Deck (on the Deck it runs docked, drawn at 675p; a few seconds after arriving in a kingdom run slower). Tested: the opening on Bowser's airship, the Cap Kingdom, Cappy and the first controls, the guide videos, Two-Player Mode (PC). The rest of the game is still being tested. |
| Super Smash Bros. Ultimate | `01006A800016E000` | 13.0.5 (update needed) | ✅ Playable | 60 fps on Windows: the opening, menus, matches against the CPU on every stage tried, four players with four controllers, saving; a two-hour run of matches back to back passes. On a Steam Deck: menus at 60 fps, matches mostly 52-60. Preparing it on a Deck alone takes most of a night; a linked PC can do the compiling (see [docs/steam-deck.md](docs/steam-deck.md)). |
| Pokémon Sword | `0100ABF008968000` | 1.3.2, The Isle of Armor, The Crown Tundra | ✅ Playable | Shield's engine and fixes. 30 fps on Windows and a Steam Deck; tested: the opening, the Slumbering Weald, wild battles, saving and reloading. |
| Pokémon Scarlet and Violet | `0100A3D008C5C000`, `01008F6008C5E000` | 4.0.0 (update needed) | 🟡 In progress | 30 fps on Windows and a Steam Deck; tested: a new game through the opening and the house, the first walks in the open world, saving and reloading. Battles and the rest of the game are still being tested. |
| Kirby and the Forgotten Land | `01004D300C5AE000` | 1.0.0 (base), 1.1.0 | 🟡 In progress | 30 fps on Windows and a Steam Deck; tested: the opening, the first stage with copy abilities and Car Mouth, the world map, two players, a two-hour soak; with the 1.1.0 update: a new game through the opening, saves from 1.0.0, Waddle Dee Town, the world map and Downtown Grassland (Windows). Later stages and bosses are still being tested. The Nintendo Switch 2 Edition and Star-Crossed World are a separate purchase and not part of 1.1.0. Its online features aren't available: answer "Would you like to connect online?" with "Do Not Use". |
| Super Mario 3D World + Bowser's Fury | `010028600EBDA000` | 1.2.2 | ✅ Playable | 60 fps on Windows and a Steam Deck, docked and handheld; tested: the opening, World 1-1, the start of Bowser's Fury. |
| The Legend of Zelda: Echoes of Wisdom | `01008CF01BAAC000` | 1.1.0 | 🟡 In progress | 30 fps in play and 60 in cutscenes, as on the console, on Windows and a Steam Deck (handheld and docked); tested: a new game up to Zelda's first echo, saving and reloading. The rest of the game is still being tested. |
| Mario Tennis Aces | `0100BDE00862A000` | 3.1.0 | 🟡 In progress | 60 fps on Windows and a Steam Deck, the adventure map 30 as on the console; tested: a new game through the opening to the first adventure match, full Free Play matches on several courts, saving and reloading. The rest of the adventure is still being tested. Online play is not supported. |
| Mario Golf: Super Rush | `0100C9C00E25C000` | 4.0.0 | 🟡 In progress | 60 fps on Windows, mostly 50–60 on a Steam Deck (handheld); tested: the opening, Standard Golf on the Rookie Course against the computer, whole holes played out. The other courses and modes are still being tested. Online play is not supported. |
| The Legend of Zelda: Breath of the Wild | `01007EF00011E000` | 1.9.0 with its DLC | 🟡 In progress | 30 fps on Windows. On a Steam Deck (handheld, 720p), tested from an outdoor save on the Great Plateau: 30 fps standing, 28.4–29.9 walking and 25–26 while turning the camera. A 22-minute run passed. The rest of the game is untested. |
| Metroid Dread | `010093801237C000` | 2.1.0 | 🟡 In progress | Mostly 60 fps on Windows and a Steam Deck; tested: the title, file menu and first area. The rest of the game are untested. |
| Unicorn Overlord | `010069401ADB8000` | 1.05 with its two add-ons | 🟡 In progress | On a PC, tested through the prologue and first stage, saving and loading. On a Steam Deck, the title and first map run at 60 fps, 30 with a unit picked and 30–58 in battle. The later overworld, recruiting, shops, colosseum, add-ons, online play and a two-hour run are untested. |
| Pokémon Legends: Arceus | `01001F5010DFA000` | 1.1.1 | 🟡 In progress | 30 fps on a PC through Jubilife Village. On a Steam Deck (handheld, 720p), mostly 30 fps in Jubilife Village and the Obsidian Fieldlands. Tested: the opening, beach, first catches, village, first and wild battles, Fieldlands, saving and reloading. The rest of the game, 1440p, a windowed Steam Deck and a two-hour run are untested. |
| Sid Meier's Civilization VII | `0100C3601518C000` | 1.5.1.1 with its DLC | 🟡 In progress | Mostly 55–60 fps on Windows; tested: a new game to turn 15, saving and reloading, a half-hour session, and a local wireless match between two copies. 2K's online play isn't available: leave out signing in. Local wireless also tested with three players, a 40-turn game and rejoining after a drop. On a Steam Deck (handheld) 55–60 fps on the map. Later ages are untested. |
| Final Fantasy Resonance | `0100606026F12000` | 1.0.1 (update needed) | 🟡 In progress | 30 fps on Windows; tested: the opening and the village with its fires. Not tested on a Steam Deck yet. The rest of the game is untested. |
| Fire Emblem: Three Houses | `010055D009F78000` | 1.2.0 (update needed) | 🟡 In progress | 30 fps on Windows (it dipped to 20–24 at times while the PC was busy); tested: a new game through the opening movie, Sothis, the name entry and the lords to the prologue battle, with attacks, battle scenes, level-ups and enemy phases. The monastery, later chapters, the DLC and the Steam Deck are untested. |
| Paper Mario: The Origami King | `0100A3900C3E2000` | 1.0.0 (base), 1.0.1 | 🟡 In progress | 30 fps on Windows; tested: a new game through the prologue (Toad Town, the castle, the dungeon, Olivia, the 1,000-Fold Arms, the hammer, the first save block), the first ring battle (ring moves, lineups, boots and hammer attacks) and the start of Whispering Woods; with the 1.0.1 update: the title, saves from 1.0.0, the climb to the ramparts, the first ring battle and Whispering Woods. The 1,000-Fold Arms are aimed with the right stick in place of tilting the controller. The rest of the game and the Steam Deck are untested. |
| Paper Mario: The Thousand-Year Door | `0100ECD018EBE000` | 1.0.1 (update needed) | 🟡 In progress | 30 fps on Windows; tested with 1.0.1: the title, a new file, the opening story, Peach in Rogueport, Mario's arrival in the harbor, the first Save Block, Continue from that save and the first battle (Lord Crump) won. Not tested yet: action command timing, the rest of the game, the Steam Deck. |
| Groove Coaster: Wai Wai Party!!!! | `0100EB500D92E000` | 1.0.22 or 1.0.21 (update needed) | 🟡 In progress | 60 fps on Windows, with sound in time; tested: the title, the tutorial, menus and song choice, whole songs on Easy, Normal and Hard with their results, the 49 DLC packs, Play With Others for four players, Collections, Missions, Challenge, Records and Config. On a Steam Deck one song played through at 60 fps with its sound in time (1.0.21). Master (unlocked by a Hard clear), online play, and DLC songs on the Deck are untested. |
| Luigi's Mansion 3 | `0100DCA0064A6000` | 1.4.0 (update needed) | 🟡 In progress | 30 fps on Windows; tested: a new game through the hotel lobby, Luigi's room, the night scenes and the King Boo chase, the Parkade and the Poltergust tutorial, the Goob fight in the Grand Lobby and the gold key. Gooigi, the upper floors, the Multiplayer Pack DLC, a two-hour run and the Steam Deck are untested. |
| The Legend of Zelda: Skyward Sword HD | `01002DA013484000` | 1.0.1 (update needed) | 🟡 In progress | 60 fps on Windows, with sound; tested: the opening movie, the title, a new game with name entry and the opening through Link's room and the Knight Academy. With a Pro Controller the game uses Button-Only Controls; turn "Use Motion Controls for Aiming" Off in Options. On a Steam Deck the opening to Link's room runs at 56–60 fps; since 0.3.8 its sound plays at the right speed there. Skyloft outdoors, sword play and the rest of the game are untested. |
| Mario Kart 8 Deluxe | `0100152000022000` | 4.0.1 (update needed), Booster Course Pass | 🟡 In progress | 60 fps on Windows, with sound; tested: the title (press L+R), choosing a Mii, the menus with their preview clips, 150cc Grand Prix races to the results, and a VS race on a Booster Course Pass course (its characters and 12 cups show). On a Steam Deck the menus work since 0.3.6 and a race averaged about 50 fps (40–60). Battle, Time Trials, local multiplayer and online play are untested. |
| Kingdom Hearts HD 1.5+2.5 ReMIX (Nintendo Switch 2 edition) | `010090C022978000` | 1.0.0 (no update) | 🟡 In progress | Tested on Windows: all five games start from the collection's menu (offline: answer Yes to playing without converting Cloud Version saves); fields at 60 fps, story scenes at 30 (as made), with sound. Kingdom Hearts Final Mix to its first save point (saving and loading after a restart work) and its theater; Re:Chain of Memories to Traverse Town; Kingdom Hearts II Final Mix through Roxas's first day to the save point on day 2 (saving and loading after a restart work); Birth by Sleep Final Mix to Ventus in the Land of Departure; the 358/2 Days theater; going back to the menu from a game. Prepare converts all six programs (about 75 GB). On a Steam Deck, Kingdom Hearts Final Mix started directly plays at 44–53 fps with saving and loading; the other games there are untested. Saving in Re:Chain of Memories and Birth by Sleep and the rest of each game are untested. |
| Bayonetta | `010076F0049A2000` | 1.1 (update needed) | 🟡 In progress | Tested on Windows through the Prologue (graveyard lessons, Witch Time, the large angel, into the car chase), saving and continuing from a checkpoint; 55–60 fps in fights, cutscenes 30. On a Steam Deck: 33–45 fps in the Prologue, continuing from a save works (preparing it on the Deck takes about two hours). Chapter I onward untested. 0.4.1 fixes the stop at the first attack with another weapon (prepare it again); not every weapon combination is tested. |
| Bayonetta 2 | `01007960049A0000` | 1.2 (update needed) | 🟡 In progress | Tested on Windows: the opening movies, the title and menus, a new game through the Prologue's narration, cutscenes and combat lessons, the fight on the fighter jets (Umbran Climax, Witch Time), jumping from jet to jet onto the train, and the Belief boss fight on the bridge; continuing from an autosave, the Continue? screen after a death, the pause menu. 60 fps in menus and fights, cutscenes 30 as on the Switch; music, effects and voices play. Since 0.4.9 its code converts to a third of the size (Prepare is much quicker); re-tested on Windows with it: the title, menus, continuing, the jet fight and about 20 minutes of the Belief fight over several checkpoints (no crash or stall; not beaten by the test script). On a Steam Deck with the 0.4.9 build: 60 fps in the title, menus, the jet fight (first play, short dips while shaders are made) and the Belief fight; up to about 1 GB of graphics memory. The end of the Belief fight and Chapter I onward are untested. |
| Bayonetta 3 | `01004A4010FEA000` | 1.2.0 (update needed) | 🟡 In progress | Tested on Windows: the title and menus, a new game through the whole Prologue (both bosses, the results screen), Chapter Select, the items and archives screens, the first fight of Chapter 1 and exploring on through the Passage of Mysteries (60 fps while exploring), retrying after a death, continuing after a restart; a session of over 11,000 frames in Chapter 1; 55–60 fps in the Prologue's fights, 50–60 in Chapter 1's first area, cutscenes 30; music, effects and voices play. On a Steam Deck: 42–52 fps in the Prologue's first fight, 56–60 in Chapter 1's first fight and while exploring, with sound; saving and continuing work (preparing it on the Deck takes about an hour). It uses up to 5.8 GB of graphics memory on the Deck, close to the limit: long Deck sessions are untested. Chapter 1 from its second Verse onward and a later save point are untested. |
| Pokémon Legends: Z-A | `0100F43008C44000` | 2.0.2 (update needed), Mega Dimension | 🟡 In progress | 30 fps on Windows; tested: a new game from the start through Lumiose City (the station, the first battles, Hotel Z, the Battle Zone at night), the Pokémon Center, and catching and battling in Wild Zone 1; a two-hour run stayed steady in memory. On a Steam Deck 30 fps in Lumiose City (Game Mode). Rogue Mega battles, the later story, the Mega Dimension DLC's content, long play while moving around, online features and the rest of the game are untested. |
| Sports Story | `010025B0100D0000` | 1.0.5 (update needed) | 🟡 In progress | Mostly 55–60 fps on Windows; tested: the title, the opening, the intro to walking on the beach and into the town, saving and loading after a restart. Steam Deck: plays at mostly 30–35 fps in the town and on the beach. The sports and the rest of the game are untested. |
| Final Fantasy XV Pocket Edition HD | `010068F00AA78000` | 1.1.0 (update needed) | 🟡 In progress | 60 fps on Windows; tested: the title, a new game's opening, pushing the car and walking around Hammerhead, docked and handheld, continuing from a save. Steam Deck: plays at about 32 fps in Hammerhead. The story after Hammerhead and fights are untested. |
| Pokémon Shining Pearl | `010018E011D92000` | 1.3.0 (update needed; 1.1.1 also works) | 🟡 In progress | 30 fps on Windows; tested: the intro, Twinleaf Town, Route 201, Lake Verity, choosing a starter and the first battle, autosaves and continuing. Steam Deck: starts in about 16–22 s from an SD card, plays at mostly 26–30 fps in Twinleaf Town. The rest of the game is untested. |
| Pokémon Brilliant Diamond | `0100000011D90000` | 1.3.0 (update needed) | 🟡 In progress | 30 fps on Windows; tested: the language pick, the intro, a new game, the bedroom, saving, Twinleaf Town, meeting Barry, and continuing after a restart. Colours as in Shining Pearl. Steam Deck: continuing a save and walking in Twinleaf Town at mostly 30 fps (short check). Shares Shining Pearl's fixes; the rest of the game is untested. |
| Pokémon Mystery Dungeon: Rescue Team DX | `01003D200BAA2000` | 1.0.2 (update needed) | 🟡 In progress | 30 fps on Windows; tested: the opening, the personality quiz, choosing a partner, naming and the first floor of Tiny Woods. Continuing from the game's own dungeon save works; the rescue base is untested. Steam Deck: 30 fps to the first floor of Tiny Woods. |
| Groove Coaster Future Performers | `01003F80212D8000` | 1.0.15 (update needed) | 🟡 In progress | 60 fps on Windows, with sound in time; tested: the title (hold a button), menus, Performance mode, a whole song on Easy with its results. One dialog's text runs over itself. Steam Deck: works (confirmed by a player). Story mode and harder difficulties are untested. |
| Mario & Luigi: Brothership | `01006D0017F7A000` | 1.0.0 (no update) | 🟡 In progress | 30 fps on Windows (as made), with sound; tested: the autosave notice, the opening movie, a new game on the first island (walking, jumping, climbing the ledges), the first battle (jump attacks, counters, the command blocks), the autosave, and Resume from the title's Load screen. The first start shows its loading picture for about two minutes. The rest of the game and the Steam Deck are untested. |
| Super Mario Bros. Wonder | `010015100B514000` | 1.2.1 (update needed) | 🟡 In progress | 60 fps on Windows (a few short dips to about 50), with sound. Tested: the title (press L+R), the user and character choice, the opening in the Flower Kingdom with King Bowser, the first world map, the first course with its checkpoint and Wonder Flower, losing lives and a game over, saving and continuing from the title. The rest of the game, more than one player and the Steam Deck are untested. |
| Super Mario RPG | `0100BC0018138000` | 1.0.1 (update needed) | 🟡 In progress | 55–60 fps on Windows in fields and battles (story scenes 35–45), with sound; tested: the title, the opening movie, a new game through Bowser's Keep, its battles and the Bowser fight, Mario's Pad, autosaves and continuing from them. The rest of the game and the Steam Deck are untested. |
| Mario Strikers: Battle League | `010019401051C000` | 1.3.2 (update needed) | 🟡 In progress | Local play only (no online). Tested on Windows: the opening movie, title, Fútbot's first lesson, the main menu from a save, and a full Quick Battle match against the computer (goals, half time, end scenes, rematch). Quitting a lesson or a match from the pause menu goes back to the menus. Matches and lessons run at 60 fps, menus at 30. There is sound (checked from a recording of it, not by ear). Since 0.4.1 it is converted with one corrected switch table and was re-tested on Windows. Steam Deck (handheld), before that change (not re-tested since): lessons run at 60 fps, menus at 30, and matches mostly at 55 to 60, dipping to 25 to 30 in goal scenes and highlights; quitting works there too. |
| Tomodachi Life: Living the Dream | `010051F0207B2000` | 1.0.4 (update needed) | 🟡 In progress | About 30 fps on Windows, with sound (checked from recordings, not by ear). Tested: a new game with name entry (Homeport's keyboard), making a first Mii with help, placing its house, the food shop, feeding it, a gift and its first level up, the head rub, the Wishing Fountain and the first Mii News, the face editor (hair, glasses), a second Mii made with help, saving from the menu, autosaves and continuing after a restart. After Prepare, a new game's opening draws without waiting for shaders. Relationships between Miis, the later shops, drawing your own items, touch and local play are untested; on the Steam Deck only the start of a new game was tried (30 fps). |
| Pokémon FireRed and LeafGreen (Nintendo Switch) | twelve titles, one per version and language (English FireRed `0100554023408000`) | 1.0.0 (no update) | 🟡 In progress | 60 fps on Windows with sound; tested: the title, a new game through Oak's introduction, Pallet Town, Oak's lab, the first battle, saving and continuing; LeafGreen and every other language to Pallet Town and saving. Steam Deck: English FireRed at 60 fps in handheld mode (5 minutes from a save). The rest of the game is untested. |
| Pokémon: Let's Go, Pikachu! / Let's Go, Eevee! | `010003F003A34000` / `0100187003A36000` | 1.0.2 (update needed) | 🟡 In progress | 30 fps on Windows with music; tested with Let's Go, Pikachu!: the intro, a new game, Pallet Town, Professor Oak on Route 1, catching the partner, Oak's lab, wild catches on Route 1, saving and continuing; Let's Go, Eevee!: the intro, a new game and saving. A normal controller works (throw with A; aiming by motion isn't supported). Steam Deck: both at 30 fps (short checks). Trainer battles and the rest of the game are untested. |
| Tokyo Mirage Sessions #FE Encore | `0100A9400C9C2000` | 1.0.0 (no update) | 🟡 In progress | Tested on Windows at 30 fps: a new game, the opening movies, the Topic tutorial, walking around Daitama OBS, meeting Tsubasa, the audition and the attack, the darkened Daitama OBS and the gate, the first steps in the Idolasphere (Daitama Upper Lv.), the menu, saving and continuing after a restart. To reach Tsubasa, go around the audition queue (right along the railing, up the corridor and back along the other side); earlier notes that she doesn't appear were our mistake. First battle not yet tested, please report (nothing after it is tested either). Preparing it with 0.4.10 as released took about 20 minutes on our PC. Sound wasn't checked by ear. Steam Deck: 30 fps continuing a save in Daitama OBS, about 2.7 GB of graphics memory (a short check). It's the first 32-bit game Homeport supports. |
| Super Mario Galaxy (Nintendo Switch, 2025) | `010099C022B96000` | 1.3.1 (update needed) | 🟡 In progress | 60 fps on Windows, with sound; tested: the title, a new file (icon and mode), the storybook opening, walking around the Star Festival, the Ray Surfing tutorial (tilt with L + left stick), and continuing the file after a restart. The star pointer follows the motion sensor (Steam Deck, or a controller with one; PlayStation controllers only over USB), the mouse or a finger (no sensor: hold L and use the right stick); the right stick turns the camera only. Without a sensor, hold L and use the left stick to tilt (Ray Surfing, the Star Ball). Every start shows "Initializing system..." for a few seconds. Steam Deck not tested yet (Super Mario Galaxy 2, the same program, reaches its file select there at 60 fps). Movies and everything after the Star Festival are untested: please report how far you get. |
| Super Mario Galaxy 2 (Nintendo Switch, 2025) | `0100FD8022DAA000` | 1.3.1 (update needed) | 🟡 In progress | 60 fps on Windows, with sound; tested: the title, a new file, the storybook opening level (the walk to the castle and Bowser's attack), the first steps in front of the castle, and continuing the file after a restart. The star pointer follows the motion sensor (Steam Deck, or a controller with one; PlayStation controllers only over USB), the mouse or a finger (no sensor: hold L and use the right stick); the right stick turns the camera only. Without a sensor, hold L and use the left stick to tilt (Ray Surfing, the Star Ball). Every start shows "Initializing system..." for about 10 seconds (up to a minute the first time). Steam Deck: title and file select at 60 fps (a short check). Movies and everything after the opening level are untested: please report how far you get. |
| Xenoblade Chronicles 3 | `010074F013262000` | 3.0.0 (update needed), Expansion Pass | 🟡 In progress | 30 fps on Windows, with sound; tested: a new game through the opening movie and the first events into the first battle tutorial, and a 100% save made on the Switch (game version 1.3.0, with DLC): the load menu shows the saves with their pictures, the save loads into the City, walking, the main menu, saving and continuing. The picture of a save made in Homeport is black. Steam Deck: a save loads into the world at 21–30 fps (a short check); longer Deck play is untested, please report. The rest of the story and Future Redeemed are untested. |
| Golf Story | `010015E00A1F8000` | 1.0.1 (update needed) | 🟡 In progress | 60 fps on Windows. Tested: the title, the menus, a new Story file through the opening to the first shots of golf, and continuing the file after a restart. English by default; it follows Homeport's game language for Japanese and Chinese, the game's other languages (a save keeps the language it has; Y in the game's Settings changes it). Steam Deck, sound and a full round of golf are untested. |
| Kirby's Return to Dream Land Deluxe | `01006B601380E000` | 1.0.0 (no update; updates not tested) | 🟡 In progress | 60 fps on Windows (a few short dips to about 50 in Stage 1-1); tested: the opening movie, creating a file, the story's opening, the Cookie Country map, the start of Stage 1-1, Lor Starcutter, saving and continuing after a restart. Online features aren't available: answer "Would you like to connect online?" with "Don't Connect". Later levels, bosses, Merry Magoland, two or more players and the Steam Deck aren't tested yet. |
| The Legend of Zelda: Tears of the Kingdom | `0100F2C0115B6000` | 1.5.0 (update needed) | 🟡 In progress | About 30 fps on Windows; tested: the opening with Zelda, Great Sky Island, Ultrahand (pick up, move, stick together), saving and continuing. The Steam Deck isn't tested yet. Preparing it needs a lot of memory (16 GB or more recommended) and about 22 GB of disk space. |
| Ultra Street Fighter II: The Final Challengers | `01007330027EE000` | 1.1.1 (update needed) | 🟡 In progress | 60 fps on Windows; tested: the title, the main menu, a full Arcade fight, Versus with a second player, the pause menu, changing an option, and the options and progress kept after a restart. Sound plays (since 0.4.18); the opening movie is black for about 30 seconds (its sound plays) before the title. Online play isn't available. The rest of Arcade, Buddy Battle, Way of the Hado (motion controls) and the Steam Deck aren't tested yet. |
| Super Mario Maker 2 | `01009B90006DC000` | 3.0.3 (update needed) | 🟡 In progress | 60 fps on Windows (short dips at loading screens); tested: the title (press L + R), Course Maker (placing blocks, playing the course), Story Mode's opening and first job, saving and continuing after a restart. Course World works with OpenCourse World (opencourse.world, since 0.4.20, early support: browsing and playing tested; uploads, likes and comments not tested yet), turned on under Advanced on the game's page; without it, online features need Nintendo's servers and don't work. World Maker, later Story jobs and two players aren't tested yet. Steam Deck: works very well (a player's report on 0.4.16). |
| Splatoon 3 | `0100C2500FC20000` | 12.0.1 (update needed; Inkopolis and Side Order add-ons optional) | 🟡 In progress | Offline only: online play, the lobby and Splatfests aren't available. Tested on Windows: character creation and the Splatlands tutorial up to its "look left and right" lesson (aiming with the right stick, swimming in ink and up inked walls), 19 minutes without a crash, about 60 fps. Not tested yet: the end of the tutorial (the game saves only then), saving and continuing, Splatsville, Hero Mode and the Steam Deck. Please report how far you get. |
| Super Mario 3D All-Stars | `010049900F546000` | 1.1.4 (update needed) | 🟡 In progress | All three games start on Windows. **Super Mario Sunshine:** 30 fps (as made); tested: the intro, the title, a new file and the start of Delfino Airstrip. **Super Mario Galaxy:** 60 fps; tested: a new file, the storybook and walking through the Star Festival, and the file still there after a restart. The star pointer follows the motion sensor, the mouse or a finger (no sensor: hold L and use the right stick). **Super Mario 64:** 30 fps; lightly tested: the title, a new file, the castle grounds and the castle's hall, also started from the menu (courses and saving untested). The launcher menu works at 60 fps. Sound, Steam Deck and everything past the first area are untested. |
| Pikmin 4 | `0100B7C00933A000` | 2.0.1 (update needed) | 🟡 In progress | Early look, tested on Windows with the 2.0.0 update and, from its autosave on, 2.0.1 (16 minutes at 30 fps; the blue screens after about ten minutes on an NVIDIA PC are fixed): the title, a new game, the opening story and the start of Olimar's prologue in the house (rushing the flower pots, the first red Pikmin, whistling and throwing them, the Voyage Log, the green fence), the autosave at the start of the prologue and Continue. 30 fps, as the Switch (earlier builds fell to 17-27 fps after a few minutes). The game translates its shaders while you play (short hitches the first time). The tutorial videos sometimes show a black box; once in our six runs the dialogue under the first one didn't go on (quit and Continue). Not tested yet: the rest of the prologue, the Rescue Corps with Oatchi, the next autosave, and the Steam Deck. Please report how far you get. |
| Theatrhythm Final Bar Line | `010081B01777C000` | 1.0.5 (update needed; add-ons optional) | 🟡 In progress | 60 fps on Windows; tested: the opening movie, the title, the main menu, Series Quests (unlocking Final Fantasy II, Edit party), the tutorial's music stages (cleared), Final Fantasy II's first quest song (Battle Theme 1) from start to end, its results screen, and progress kept after a restart. Assign at least one character with + (Edit party) before selecting a title, as the tutorial asks. Rarely (about one start in ten in our runs) it crashes while loading, before the title: if it crashes at start, start it again. Other songs and series, Event stages, Music Stages, sound and the Steam Deck aren't tested yet. |
| Rhythm Heaven Groove | `0100D9F01D474000` | 1.0.0 (no update) | 🟡 In progress | 60 fps on Windows; tested: the first-start questions, the TV timing check (press on the fourth beat you hear; it wants about 20 presses before it answers), the main menu, saving and continuing (the timing check isn't asked again), and the first rhythm game (Hoop Trundling) from its tutorial through a whole play to its results. On a Steam Deck it boots from a save to the main menu at 60 fps (short check). Other rhythm games, Play with Friends and play on the Deck aren't tested yet. |
| Dragon Quest Monsters: The Withered World | `01000F1021FB0000` | 1.0.1 (update needed) | 🟡 In progress | Early look, 30 fps on Windows (as the Switch); tested: the language choice, the title, a new game (name, first settings), the storybook opening, the start of the story in the Withered World desert (Bianca and Nera, the first monster), walking in the desert, the first autosave and Continue, and the first battles. A 60 fps setting is under Advanced on the game's page (off by default; movies still play at 30). The add-on packs and the Steam Deck aren't tested yet. Please report how far you get. |
| Dragon Ball FighterZ | `0100A250097F0000` | 1.50 (update needed; DLC optional) | 🟡 In progress | 60 fps on Windows; tested: the title, Play offline, the Offline Lobby and its first-visit tutorial (Z Capsules, quests), Warp to Practice, Training with a team of three (character select, Z Assists) and a Training fight against the dummy (moves, combos, supers), and progress kept after a restart. Loading the Offline Lobby takes about a minute and a half. Some lobby clouds draw as flat yellow. Online play, Story, Arcade, Local Battle, sound by ear and the Steam Deck aren't tested yet. |
| Fast & Furious: Arcade Edition | `0100C9C022FC2000` | 1.908 (update needed) | 🟡 In progress | Early look, 30 fps on Windows; tested: the title, the car upgrade screen, a whole race in Hong Kong (gas is ZR), the result and the name entry after it, and progress kept after a restart. Other tracks, local multiplayer and the Steam Deck aren't tested yet. |
| Fire Emblem Engage | `0100A6301214E000` | 1.0.0 (no update needed; DLC optional) | 🟡 In progress | Early look, 30 fps on Windows (as the Switch); tested: the opening movie, the title, a new game (appearance, name), the prologue cutscenes, the prologue map (moving, the Attack menu, the combat forecast) and the first fight with its battle scene, the autosave and Continue. Updates (2.0.0), the Expansion Pass content, playing further and the Steam Deck aren't tested yet. |
| Xenoblade Chronicles 2 | `0100E95004038000` | 3.0.1 (update needed; DLC and Torna optional) | 🟡 In progress | Early look, 30 fps on Windows (as the Switch); tested: the title, a new game, the opening movie and the first events with sound and subtitles, the first battle, walking around Argentum, the main menu, saving and continuing. A rare hang on "Loading" seen in our tests is fixed; if a start still stays on "Loading", please report it. Torna ~ The Golden Country and the rest of the story are untested; not tested on the Steam Deck yet. |
| Donkey Kong Country: Tropical Freeze | `0100C1F0051B6000` | 1.0.2 (update needed) | 🟡 In progress | 60 fps on Windows; tested: the title, a new file (single player, controller and character select), the opening movie (about 3.5 minutes, it can't be skipped the first time) and the start of the first level (1-1 Mangrove Cove: the plane crash, running, swimming, enemies) at a steady 60 fps. Shaders are made while playing the first time (short hitches). Sound reaches the speakers (music and the movie's sound measured, not yet heard by ear). The rest of the game and the Steam Deck aren't tested yet. |
| Monster Hunter Generations Ultimate | `0100770008DD8000` | 1.4.0 (update needed) | 🟡 In progress | Early look, 30 fps on Windows (as the Switch); tested: the title, Create New Character (name, looks, Hunting Style, Hunter Arts), saving the character, the opening in Bherna village (the chief's talk) and walking around the village. Quests, the Steam Deck, local and online play aren't tested yet. |
| Metroid Prime Remastered | `010012101468C000` | 1.0.0 (no update) | 🟡 In progress | 60 fps on Windows; tested: the opening movie, the title, the main menu, a new file (difficulty), the intro on the Frigate Orpheon (the cutscene of Samus landing) and the first minutes of play on the Frigate (HUD, arm cannon, the world lit). Loading the first area takes about a minute. The rest of the game, sound by ear and the Steam Deck aren't tested yet. |
| Picross S GENESIS & Master System edition | `010089701567A000` | 1.1.0 (update needed) | 🟡 In progress | 60 fps on Windows; tested: the title, the main menu, Picross mode, the first puzzle (5x5) solved with the controller, its result picture, and the solved puzzle still shown after a restart. The Steam Deck and touch controls aren't tested yet. |
| PICROSS Records of The Shield Hero | `01004C602018A000` | 1.0.0 (no update) | 🟡 In progress | 60 fps on Windows; tested: the title, the main menu, Episode 1, the first puzzle (5x5) solved with the controller, its result picture, and the solved puzzle still shown after a restart. The Steam Deck and touch controls aren't tested yet. |
| Picross: Juufuutei Raden's Guide for Pixel Museum | `01003D2020ABA000` | 1.1.1 (update needed) | 🟡 In progress | 60 fps on Windows; tested: the opening, the title, the museum, the first puzzle (5x5) solved with the controller, its artwork and the curator's commentary, and the game going on from the museum after a restart. The Hakone Travelogue DLC isn't tested. The Steam Deck and touch controls aren't tested yet. |
| Picross X: Picbits vs Uzboross | `0100F08018840000` | 1.1.0 (update needed) | 🟡 In progress | 60 fps on Windows; tested: the title, the tips, Single mode (menus use a pointer moved with the left stick), the practice puzzle and a timed round-1 puzzle solved with the D-pad and A, and progress (tips seen, tutorial done) kept after a restart. The Steam Deck and touch controls aren't tested yet. |
| Picross Lord of the Nazarick | `010012100E8DC000` | 1.0.0 (no update) | 🟡 In progress | 60 fps on Windows; tested: the title, the opening story, the first puzzle of Memories (5x5) solved with the controller, its result picture, and the solved puzzle still shown after a restart. The Steam Deck and touch controls aren't tested yet. |
| Kemono Friends Picross | `01004B100BDA2000` | 1.0.0 (no update) | 🟡 In progress | 60 fps on Windows; tested: the title, the main menu, Picross mode, the first puzzle (5x5) solved with the controller, its result picture, and the solved puzzle still shown after a restart. The Steam Deck and touch controls aren't tested yet. |
| Picross S SNK CLASSICS & NEOGEO edition | `0100122023706000` | 1.0.3 (update needed) | 🟡 In progress | 60 fps on Windows; tested: the title, the main menu, Picross mode, the first puzzle (5x5) solved with the controller, its result picture, and the solved puzzle still shown after a restart. The Steam Deck and touch controls aren't tested yet. |
| Picross S CAPCOM CLASSICS edition | `01009AD023F90000` | 1.0.3 (update needed) | 🟡 In progress | 60 fps on Windows; tested: the title, the main menu, Picross mode, the first puzzle (5x5) solved with the controller, its result picture, and the solved puzzle still shown after a restart. The Steam Deck and touch controls aren't tested yet. |
| Picross -LogiartGrimoire- | `010061501E5C4000` | 1.0.0 (no update) | 🟡 In progress | 60 fps on Windows; tested: the opening, the title, the Main Mode, the first puzzle (5x5) solved with the controller, its result picture, and the solved puzzle still shown after a restart. Its tutorial puzzle also takes the controller. The Steam Deck and touch controls aren't tested yet. |
| Picross S CLIMAX | `01006E8027DAE000` | 1.0.1 (update needed) | 🟡 In progress | 60 fps on Windows; tested: the title, the main menu, Picross mode, the first puzzle (5x5) solved with the controller, its result picture, and the solved puzzle still shown after a restart. The Steam Deck and touch controls aren't tested yet. |
| Picross S Doraemon & F Characters Edition | `01002B901FA74000` | 1.0.0 (no update) | 🟡 In progress | 60 fps on Windows; tested: the title, the main menu, Picross mode, the first puzzle (5x5) solved with the controller, its result picture, and the solved puzzle still shown after a restart. The Steam Deck and touch controls aren't tested yet. |
| Picross S KONAMI ANTIQUES edition | `0100D730260E4000` | 1.0.1 (update needed) | 🟡 In progress | 60 fps on Windows; tested: the title, the main menu, Picross mode, the first puzzle (5x5) solved with the controller, its result picture, and the solved puzzle still shown after a restart. The Steam Deck and touch controls aren't tested yet. |
| Picross S NAMCO legendary edition | `010015101DEF8000` | 1.0.2 (update needed) | 🟡 In progress | 60 fps on Windows; tested: the title, the main menu, Picross mode, the first puzzle (5x5) solved with the controller, its result picture, and the solved puzzle still shown after a restart. The Steam Deck and touch controls aren't tested yet. |
| Picross S | `0100BA0003EEA000` | 1.6.2 (update needed) | 🟡 In progress | 60 fps on Windows; tested: the title, the main menu, Picross mode, the first puzzle (5x5) solved with the controller, its result picture, and the solved puzzle still shown after a restart. The Steam Deck and touch controls aren't tested yet. |
| Picross S2 | `0100C9600A88E000` | 1.5.3 (update needed) | 🟡 In progress | 60 fps on Windows; tested: the title, the main menu, Picross mode, the first puzzle (5x5) solved with the controller, its result picture, and the solved puzzle still shown after a restart. The Steam Deck and touch controls aren't tested yet. |
| Picross S3 | `010079200D330000` | 1.5.3 (update needed) | 🟡 In progress | 60 fps on Windows; tested: the title, the main menu, Picross mode, the first puzzle (5x5) solved with the controller, its result picture, and the solved puzzle still shown after a restart. The Steam Deck and touch controls aren't tested yet. |
| Picross S4 | `0100C250115DC000` | 1.4.2 (update needed) | 🟡 In progress | 60 fps on Windows; tested: the title, the main menu, Picross mode, the first puzzle (5x5) solved with the controller, its result picture, and the solved puzzle still shown after a restart. The Steam Deck and touch controls aren't tested yet. |
| Picross S5 | `0100AC30133EC000` | 1.3.2 (update needed) | 🟡 In progress | 60 fps on Windows; tested: the title, the main menu, Picross mode, the first puzzle (5x5) solved with the controller, its result picture, and the solved puzzle still shown after a restart. The Steam Deck and touch controls aren't tested yet. |
| Picross S6 | `010025901432A000` | 1.3.2 (update needed) | 🟡 In progress | 60 fps on Windows; tested: the title, the main menu, Picross mode, the first puzzle (5x5) solved with the controller, its result picture, and the solved puzzle still shown after a restart. The Steam Deck and touch controls aren't tested yet. |
| Picross S7 | `01009B2016104000` | 1.2.0 (update needed) | 🟡 In progress | 60 fps on Windows; tested: the title, the main menu, Picross mode, the first puzzle (5x5) solved with the controller, its result picture, and the solved puzzle still shown after a restart. The Steam Deck and touch controls aren't tested yet. |
| Picross S8 | `01002CE017D26000` | 1.0.0 (no update) | 🟡 In progress | 60 fps on Windows; tested: the title, the main menu, Picross mode, the first puzzle (5x5) solved with the controller, its result picture, and the solved puzzle still shown after a restart. The Steam Deck and touch controls aren't tested yet. |
| Picross S9 | `010021A0197BA000` | 1.0.1 (update needed) | 🟡 In progress | 60 fps on Windows; tested: the title, the main menu, Picross mode, the first puzzle (5x5) solved with the controller, its result picture, and the solved puzzle still shown after a restart; music and sounds play (measured). The Steam Deck and touch controls aren't tested yet. |

✅ Playable: through what was tested without crashes or blocking glitches.
🟡 In progress: starts and runs, but hasn't been played enough yet; testers
wanted. Anything we know is wrong is in its notes. ❌ Not working.
❔ Untested. Tried a game? Add a row with what you tested, what went wrong,
and the Homeport version.

## Good to know

- **Where things are.** Each game has its own folder under the games
  folder: the converted game, `save/` and `saves/` (your saves),
  `save_backups/` (every copy Homeport replaced), `shader_cache/`,
  `crash_reports/`, `last_run.log` (when started from Steam or a shortcut).
- **Backups.** A prepared game's folder is complete: copy it anywhere and
  bring it back with **Add a prepared game…** (under "Where to keep your
  games"), with no preparing again. Pick one game's folder or a folder of
  games. Homeport also finds the games in its games folder by itself,
  even after that folder was renamed or moved with Homeport. Tick **Keep
  Homeport's settings in its own folder** to keep settings, profiles and
  controls in a `settings` folder beside Homeport, so backing up Homeport's
  folder backs up everything. After moving games, press Add to Steam again
  so Steam's shortcut points at the new place.
- **What Homeport changes on your PC.** Only when you ask: Add to Steam
  edits Steam's non-Steam game list (backed up first); Desktop shortcut
  writes one shortcut; linking computers starts a small sync helper with
  Windows (Startup folder) or with your Deck (a user service). Nothing else.
- **Mods.** Under **Advanced** on a prepared game's page: add a mod's
  folder (one with a `romfs` folder in it, as mods for emulators come, or
  Atmosphère's `atmosphere/contents/<title id>/romfs`), turn each on or
  off, and choose which wins when two change the same file (the lower one).
  Mods live in the game's `mods/` folder and stay when the game is prepared
  again. They replace or add game files (button pictures, textures, text),
  or patch the game's code: `.ips`/`.pchtxt` code patches (60 fps patches
  and the like) in the mod's `exefs/` folder or Atmosphère's
  `atmosphere/exefs_patches/<name>/`. File changes apply the next time the
  game starts; code patches when the game is prepared again (the page says
  when that's needed, and names patches made for another version of the
  game). Preparing again for a code patch is quick: Homeport keeps the
  game's compiled code from the last Prepare and compiles again only the
  few files the patch changes (minutes instead of hours); turning the
  patch off again brings back the code from before without compiling. Command line: `swrc run --mod <romfs folder>` and `swrc recomp
  --patches <folder>` (both repeatable; later mods win).
  Code patches can do anything a program can do on your computer, so only
  use ones you trust.
- **30 fps.** Games run at the speed they were made for; higher frame rates
  need game-specific work.
- **First-time stutters** fade: shaders are prepared when the game is, and
  pipelines are kept from one run to the next.
  **Share shader caches with other players** (on by default; untick it on
  the setup page, or **Menu > Shader sharing** in full screen, to turn it
  off) also gets the shader pipelines other players of the same game and
  version built, and sends yours: only the game's build id and those
  lists, at most once every 30 minutes per game. No saves, no game files,
  no names. The server sees your internet address while it answers, as
  any website does, and doesn't keep it. Without internet, games start and
  play as usual.
- **Game stats**, only if you say yes: how smoothly your games run and
  whether they crash, to help us fix them. No names, no files, no saves,
  nothing you type. [What is sent, and how to turn it
  off](docs/privacy-stats.md).
- **Updates and DLC** can be added below the game. Changing either list means
  preparing the game again. **Homeport updates itself** when a new version is
  out: updates are required, so press **Update now** before you play (your
  games and saves stay as they are; offline you play as usual). See
  [Do I have to update?](docs/faq.md#do-i-have-to-update).
- **If an update breaks a game**, that game can stay on the version that
  worked: **More > Homeport version**. Homeport also offers it after a crash.
  Homeport and your other games keep updating.
- **If the game stops with an error**, Homeport shows the last log lines and
  saves a report in `crash_reports/`; the first line says which build.
- Save sync between computers is encrypted once both run this version.
  With a computer on 0.2.0 it is only checked for tampering, and works
  only on your home network. The code a Deck sends to your PC to compile
  is checked, not encrypted.

## Troubleshooting

More problems and fixes (keys, updates, Prepare, controllers, the Steam
Deck, saves, where the logs are) are in
[docs/troubleshooting.md](docs/troubleshooting.md). Common questions (is
it legal, why one version per game, mods, 32-bit games) are answered in
[docs/faq.md](docs/faq.md).

| Problem | What to do |
|---|---|
| "No prod.keys in the usual places" | Browse to your `prod.keys`. It must come from your console. |
| "Console fonts: not found" | Install your console's firmware in Ryujinx or a yuzu-family emulator, or choose its folder in Troubleshooting tools. |
| Prepare game stops at "Compiling" or "C compiler" | Windows: press Prepare game again and choose **Yes** when Windows asks to allow the installer; or install [Visual Studio Build Tools](https://visualstudio.microsoft.com/visual-cpp-build-tools/) with "Desktop development with C++" yourself. SteamOS or a `string.h` error: stay online and press Prepare game again so Homeport can set up its compiler box (needed with **Compile on: My PC** too). |
| The game window is black or closes | Homeport shows the last log lines (**Show log** has everything); update your GPU driver. |
| "is an update, not the base game" | Choose the base game as the game, and add the update to the Updates and DLC list. |
| A game stopped working after an update | More > Homeport version: choose the one it last worked with, and please report the problem. |
| Buttons feel swapped | Menu → Controllers → your pad → Layout. |
| It's not smooth | Menu → Performance shows where time goes; lower Resolution if the GPU is busy (480p on a Steam Deck in busy areas). |
| The game keeps running after I closed it | It shouldn't any more; if it does, the log in `crash_reports/` helps. |
| Something else, or you're stuck | Ask in #help on [Discord](https://discord.gg/J3yEhxJBUa), or [report it](https://github.com/maplerouteadmin-dev/homeport/issues/new/choose). |

## For developers

See [docs/developers.md](docs/developers.md) (architecture and the `swrc`
pipeline), [docs/process.md](docs/process.md) (bringing up a new game),
[docs/debugging.md](docs/debugging.md) (every diagnostic switch),
[docs/worklog.md](docs/worklog.md) and [docs/roadmap.md](docs/roadmap.md).
Homeport is MIT licensed ([LICENSE](LICENSE)). The Windows package also ships SDL 3 (SDL3.dll, zlib licence, for PC
controllers' motion sensors); the packages' THIRD-PARTY-NOTICES.txt has
the licences of what the programs carry.

Thanks to [LAS Recomp](https://github.com/peiikai/LASRecomp) (MIT), whose
work on Link's Awakening's frame jobs is ported in `la_jobs.rs`, to
[Super Odyssey PC Recomp](https://github.com/Simon3Sarkis/super-odyssey-pc-recomp)
and Power Moon Recomp (MIT), whose finding about Super Mario Odyssey's
heap locks is used in `smo.rs`, to Ryujinx (MIT), whose audio renderer
layouts the audio code follows, and to Savage Wind Recomp (MIT), whose use of
feedback loops on AMD GPUs is followed in `vk/mod.rs`, and to
[Pluckomp](https://github.com/TheDemandingNinja/Pluckomp) and TotK Recomp
(MIT), whose GPU-memory copies of the buffers the GPU writes, written back
word by word at the end of each submission, `vk/side_writes.rs` follows as
an opt-in (SWRC_GPU_SIDE_WRITES=1; licences in `vk/LICENSE.side_writes`).
