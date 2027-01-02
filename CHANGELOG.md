# Changelog

Each release of Homeport gets an entry here; the version is the one in
`crates/swrc-gui/Cargo.toml` (the self-updater compares it). See
docs/releasing.md for how a release is made.

## 0.4.29 (2027-01-01)

23 new games: 22 Picross games and Fast & Furious: Arcade Edition, plus a
fix for linking a PC and a Steam Deck on PCs with more than one network.

- **New: 22 Picross games** from Jupiter (Picross S, Picross S2, Picross
  S3, Picross S4, Picross S5, Picross S6, Picross S7, Picross S8, Picross
  S9, Picross S NAMCO legendary edition, Picross S KONAMI ANTIQUES edition,
  Picross S Doraemon & F Characters Edition, Picross S CLIMAX, Picross S
  CAPCOM CLASSICS edition, Picross S SNK CLASSICS & NEOGEO edition, Kemono
  Friends Picross, Picross Lord of the Nazarick, Picross S GENESIS & Master
  System edition, Picross X: Picbits vs Uzboross, Picross: Juufuutei Raden's
  Guide for Pixel Museum, PICROSS Records of The Shield Hero and Picross
  -LogiartGrimoire-). 60 fps on Windows; each plays from the title into a
  Picross puzzle with the controller, and progress is kept after a restart.
  Touch controls and the Steam Deck aren't tested yet.
- **New: Fast & Furious: Arcade Edition** (update v1.908 needed). 30 fps on
  Windows; tested from the title through a whole race (Hong Kong), the name
  entry after it, and progress kept after a restart. Other tracks, local
  multiplayer and the Steam Deck aren't tested yet.
- **Linking a PC and a Steam Deck (and finding an online play server at home):** on a
  Windows PC with more than one network (Ethernet and Wi-Fi, a VPN, or a
  virtual network from WSL, Hyper-V or VirtualBox), the search could go out
  on one network only and miss the Deck showing its code. Homeport now asks
  on every network. If no computer is found, the message on Windows now
  also says to set the network to Private and to try with the VPN off. Not
  yet tested with a real PC and Deck pair: please tell us how it goes.
- **Fixed: games that ask which other games were played** (the system's play
  statistics) were given an answer with no data and could read it as
  "played" (the Picross S games unlocked their bonus puzzles for games
  never played). Now the answer is "none".

## 0.4.28 (2027-01-01)

A small fix update for Super Mario Galaxy on AMD graphics cards.

- **Super Mario Galaxy 1/2 (and Galaxy in Super Mario 3D All-Stars) on AMD
  Radeon RX 7000/9000 cards on Windows:** after the opening, the levels
  and characters were drawn wrongly or not at all (thanks, Danny). AMD's
  driver doesn't read some of the game's compact 3D data correctly on these
  cards, so Homeport now converts that data itself there. Fixed, but not
  yet confirmed on an AMD card: please tell us how it looks. If it makes
  things worse, `SWRC_VKHLE_EMULATE_SCALED=0` turns the new path off.

## 0.4.27 (2027-01-01)

A small fix update for the controls in Super Mario Galaxy.

- **Bluetooth DualSense and DualShock 4 in Super Mario Galaxy 1/2 and Mario
  Tennis Aces:** the controller gave no input from the game's title screen,
  and stayed dead in Homeport and other games until it was reconnected
  (thanks, Danny). Reading its motion sensor switched it, for good, to a
  report mode Windows doesn't read. Homeport now leaves these controllers
  as they are over Bluetooth. If yours still gives no input after updating,
  turn it off and connect it again once. The trade-off: PlayStation
  controllers over Bluetooth no longer give motion aiming; aim with L +
  right stick or the mouse instead (over USB, motion aiming still works).
- **Super Mario Galaxy 1/2, Ray Surfing and the Star Ball without a motion
  sensor:** hold L and use the left stick (keyboard: Q + W/A/S/D) to tilt
  the controller (thanks, Ángela). The star pointer (L + right stick), the
  camera and real motion sensors work as before.
- **Super Mario Galaxy 1/2 in handheld mode (Steam Deck):** the console's
  motion now starts from the console held upright, as the game expects, so
  Ray Surfing's first step ("hold the console upright") can pass. Not yet
  tested on a real Steam Deck; please tell us how it goes.

## 0.4.26 (2027-01-01)

Five new games: Fire Emblem Engage, Xenoblade Chronicles 2, Donkey Kong
Country: Tropical Freeze, Monster Hunter Generations Ultimate and Metroid
Prime Remastered, plus a fix for a rare hang on loading screens and fixes
for 32-bit games and sound.

- **New: Fire Emblem Engage** (1.0.0, no update needed; DLC optional). 30
  fps on Windows, as on the Switch; tested from the opening movie and the
  title through a new game and the prologue to the first fight, and the
  autosave with Continue. Update 2.0.0, the Expansion Pass content and the
  Steam Deck aren't tested yet.
- **New: Xenoblade Chronicles 2** (update 3.0.1 needed; its DLC and Torna
  ~ The Golden Country optional). 30 fps on Windows, as on the Switch;
  tested: the title, a new game, the opening movie and the first events
  with sound and subtitles, the first battle, walking around Argentum, the
  main menu, saving and continuing. Torna and the Steam Deck aren't tested
  yet.
- **New: Donkey Kong Country: Tropical Freeze** (update 1.0.2 needed). 60
  fps on Windows; tested from the title through a new file and the opening
  movie (with sound; it can't be skipped the first time) into the first
  level, Mangrove Cove. Two players and the Steam Deck aren't tested yet.
- **New: Monster Hunter Generations Ultimate** (update 1.4.0 needed). 30
  fps on Windows, as on the Switch; tested from the title through a new
  character (the name is typed in Homeport's keyboard) to the first steps
  in Bherna village with its opening talk; music and sounds play. Quests,
  online play and the Steam Deck aren't tested yet.
- **New: Metroid Prime Remastered** (1.0.0, no update). 60 fps on Windows
  from the opening movie and the title through a new file into the first
  minutes on the Frigate Orpheon: the landing cutscene, then walking and
  shooting on the deck. Loading the first area takes about a minute. Sound
  by ear and the Steam Deck aren't tested yet.
- **Fixed a rare hang on a loading screen** (seen in Xenoblade Chronicles
  2): a thread woken from a wait could miss its turn for a lock, and a game
  thread waiting for a free file connection was then never woken. Woken
  threads now get the lock first, in every game.
- 32-bit games: more of their switch tables and callbacks are found when
  they are prepared, and the CRC32 instructions work (Monster Hunter
  Generations Ultimate needed them). **Tokyo Mirage Sessions #FE Encore:**
  press Prepare again to get one more part of its code converted (it had a
  CRC32 instruction that would have stopped the game if reached; not seen
  in our tests).
- Sound: games that send only their splitters' destinations in an update
  (not the splitters themselves) keep them. Monster Hunter Generations
  Ultimate routes every sound this way and was silent.
- A game that asks for the idle-time detection setting got an empty answer
  and stopped (Donkey Kong Country: Tropical Freeze at its opening).
- Graphics: games that map memory into a virtual pool several pieces at a
  time had every piece after the first read wrong; a render target bound
  with all of its layers picked one by one now counts as the whole target,
  so every side of a cube (reflections) is drawn (Metroid Prime Remastered;
  the Pokémon games, Pikmin 4, Dragon Quest Monsters and Dragon Ball
  FighterZ use the same path and were checked).

## 0.4.25 (2026-12-31)

Three new games: Rhythm Heaven Groove, Dragon Quest Monsters: The Withered
World and Dragon Ball FighterZ, plus fixes for handheld mode, Super Mario
3D All-Stars and Mario Tennis Aces on the Steam Deck.

- **New: Rhythm Heaven Groove** (1.0.0, the game card, no update). 60 fps
  on Windows; tested: the first-start questions, the TV timing check, the
  main menu, saving and continuing, and the first rhythm game (Hoop
  Trundling) through a whole play to its results. The TV timing check
  shows nothing per press: keep pressing on the fourth beat you hear for
  about 20 seconds and it moves on. Game card dumps trimmed a little too
  short at their end (as some dumps of this game are) now extract. Steam
  Deck: a short check to the main menu at 60 fps.

- **New: Dragon Quest Monsters: The Withered World** (update 1.0.1 needed).
  30 fps on Windows, as on the Switch; tested from the title through the
  opening story to the first autosave and the first battles. It also has a
  built-in 60 fps setting (under Advanced on the game's page, off by
  default): walking and battles keep their speed, movies still play at 30,
  and Homeport shows a short line when it measured that your computer may
  not hold 60. Not tested on the Steam Deck yet.

- **New: Dragon Ball FighterZ** (update 1.50 needed; the DLC characters are
  optional). 60 fps on Windows; tested: the title, the Offline Lobby with
  its tutorial, and a Training fight. The first trip to the Offline Lobby
  loads for about a minute and a half on a black screen, and some lobby
  clouds draw as flat yellow shapes. Online play isn't tested, and the
  Steam Deck isn't tested yet.

- **Handheld mode:** games that draw their handheld picture over the whole
  1920x1080 screen (Rhythm Heaven Groove) no longer look zoomed in on
  their top-left corner. Games that draw a 1280x720 handheld picture, such
  as Link's Awakening, stay as they were.

- **Super Mario 3D All-Stars (Super Mario Galaxy):** the same rare crash on
  a world's loading screen that 0.4.22 fixed in Super Mario Galaxy can't
  happen here either: the game's threads now take turns as on the console.

- **Mario Tennis Aces (Steam Deck):** the slow second after a match loads,
  while the crowd is drawn for the first time, is about half as long.

## 0.4.24 (2026-12-31)

A small fix update for Skyward Sword HD.

- **The Legend of Zelda: Skyward Sword HD:** the menu's chimes when you
  press A and other jingles no longer sound buzzy and distorted (thanks,
  Ángela). Sounds that hold a note restarted from their beginning many
  times a second instead of repeating their held part smoothly. Notes
  played far above their recorded pitch are smoother too. Other games
  that loop sounds the same way get the fix as well.

- **Skyward Sword HD: shorter pause when the file select opens.** The game
  unpacks a lot of textures at that moment. Homeport now does it faster
  and on more of the processor, so the pause is shorter (close to half as long on a 4-core PC). This
  helps most on PCs and Steam Decks whose graphics chip can't read these
  textures (ASTC) directly.

## 0.4.23 (2026-12-31)

A small fix update: Skyward Sword HD's sound, and Homeport reopening after
an update on Windows.

- **The Legend of Zelda: Skyward Sword HD:** no more crackle when you press
  A at the main menu (thanks, Ángela). Opening the file select makes the
  game pause for a moment (longer on slower PCs and the Steam Deck), and the
  sound ran out there and was cut off mid-wave, a crack each time. Short
  gaps in any game's sound now fade out and back in, and a skipped piece of
  sound is blended over instead of jumping. PCs whose sound device isn't
  set to 48 kHz get smoother sound too.

- **Windows: "Restart Homeport now" after an update reopens Homeport.**
  Before, Homeport closed and nothing opened (the update was installed;
  starting Homeport by hand ran the new version). Windows ended the new
  Homeport together with the old one; it now starts on its own and waits
  up to 10 seconds for the old window to close. The work a game does after
  you stop playing, started from the window, also carries on when you close
  Homeport, as it was meant to. The update to 0.4.23 itself still runs the
  old Homeport's restart, so reopen Homeport by hand this one time.

## 0.4.22 (2026-12-31)

Discord shows the game you play, Mario Tennis Aces runs and loads more
smoothly, and fixes for Super Mario Galaxy, Breath of the Wild's mouse
camera, Ultra Street Fighter II, Skyward Sword HD's sound and Legends: Z-A
on the Steam Deck.

- **New: Discord shows the game you play.** While a game runs, your Discord
  status says "Playing" with the game's name, its box art and how long
  you've played, when the Discord app runs on the same computer (nothing
  happens without it, and the game never waits for it). On by default; turn
  it off in Homeport's settings ("Show the game I'm playing on Discord") or
  hide it in Discord (Activity Privacy).

- **Homeport says when an update improved a game you have already
  prepared:** the game's list entry, its page and the full-screen home
  screen show a short note ("An update improved this game: press Prepare
  again to get ..."). Play still works as before. In this update: Breath of
  the Wild (a faster mouse camera) and Ultra Street Fighter II (the opening
  movie).

- **Super Mario Galaxy and Super Mario Galaxy 2:** fixed a rare crash on a
  world's loading screen. The game's threads take turns on one core of the
  console, and Homeport ran them side by side, so two of them could build
  graphics at the same moment. They now take turns as on the console.

- **Breath of the Wild (PC, mouse and keyboard):** the mouse turns the
  camera directly instead of pushing the right stick, so a fast flick turns
  as far as you move it, with no top speed even at the highest sensitivity
  (thanks, nightbear). Slow moves stay as before, the bow keeps small aiming
  moves, and the game's own Camera X-axis / Y-axis "Inverted" options turn
  the mouse around too. In the map the mouse is still the stick. Press
  Prepare again for Breath of the Wild to get it.

- **Ultra Street Fighter II:** the opening movie shows its pictures instead
  of 30 seconds of black with sound (thanks, JayBruh), in time with its
  music, and the title follows as before. Press Prepare again for Ultra
  Street Fighter II to get it.

- **The Legend of Zelda: Skyward Sword HD:** no more crackle in the sound
  when you press A at the main menu (thanks, Ángela). Volumes the game
  changes from moment to moment now glide as on the console instead of
  jumping, and sounds that stop end with a short fade; this can also take
  small clicks out of other games' sound.

- **Pokémon Legends: Z-A (Steam Deck):** trees and props no longer flicker
  while you move, with no launch options needed (thanks, Horft, who found
  the options that fixed it).

- **Mario Tennis Aces:**
  - PC: more room above 60 fps in matches: about a fifth less of the
    graphics thread's time per frame on our test PC, so slower PCs hold 60
    more easily.
  - Shorter stutters when a match or scene loads: loading hundreds of new
    textures at once costs about 40% less time (Steam Deck: the worst load
    frame of our test match went from about 1 second to 0.88 s; PC: 0.45 to
    0.40 s), and on a PC the 0.2-second freeze a few seconds into a match
    is gone. Other games that load many textures at once benefit a little
    too.
  - The crowd no longer flickers in and out or thins out in the stands, in
    the zoom into the stadium at the start of a match and as the camera
    moves (Steam Deck and PC).
  - Steam Deck: no more huge white glows at the top of the screen while
    receiving or aiming a Special Shot (thanks, CosmicJ). The small coloured
    lights floating around in those views are the game's own confetti.
  - Special and Zone Shots can be aimed by tilting the Steam Deck or a
    controller with a motion sensor, as on a Switch.

- **Graphics drivers:**
  - Homeport warns about a clearly old graphics driver (NVIDIA below 570 on
    Windows, AMD or Intel drivers over a year old, Mesa before 24 on Linux;
    never a Steam Deck's own) on the checklist before Prepare, and a crash
    inside the driver's own files says to update it first. A GTX 1650 on a
    mid-2024 driver crashed as Super Mario Galaxy set up its graphics; a new
    driver fixed it.
  - Hardening for some PC drivers: a draw with a broken viewport now draws
    nothing instead of reaching the driver (an Intel driver could crash),
    and the threads that draw and build shaders have more stack (an Intel
    HD driver could run out of it while building shaders).

- **In-game menu (F1):** long pages such as Controllers > Buttons scroll to
  keep the chosen row in view and end above the button hints (on the Steam
  Deck the last rows were hidden under them). On the Steam Deck the
  controller showed as "#SettingsController_SteamControllerPlayer 1"; it
  now reads "Steam Deck controls".

- **Home screen:** after Delete build, a game's tile goes back to the
  default picture instead of a darkened cover.

## 0.4.21 (2026-12-30)

Fixes only, no new games: Pokémon Legends: Z-A on the Steam Deck, less
input delay with a controller, Super Mario Bros. Wonder on AMD graphics,
and faster drawing in Mario Tennis Aces.

- **Pokémon Legends: Z-A on the Steam Deck**, thanks to Horft for the
  analysis (GitHub issues #3, #4, #5):
  - Trees and placed props (pots, cones, lamps) no longer blink or go
    missing in Lumiose City. The shader translator moved a ballot (which
    lanes of a subgroup are running) into a branch only one lane takes, so
    the culling shaders counted one object for a whole subgroup. Ballot,
    vote and shuffle results now stay where they are (all games, for shaders
    translated from now on); Z-A's affected shaders are translated again by
    themselves. Z-A also runs those shaders in subgroups of 32 (the Deck's
    own size is 64): they count 32 lanes of each ballot.
  - Move effects such as Fire Punch are drawn as on the console instead of
    as a solid orange cone: a fragment shader read a value its vertex shader
    never writes, which the console reads as (0, 0, 0, 1) and Vulkan leaves
    undefined. Vertex shaders now get such outputs as (0, 0, 0, 1) (all
    games; SWRC_NO_DEFAULT_OUTPUTS=1 turns it off).
  - Any resolution other than the game's own no longer turns the picture
    black: a depth-stencil copy to another size wrote nothing on AMD's Linux
    driver. Such copies now copy depth and stencil one after the other (all
    games).
  - The package has a new shader translator (Windows and Linux) for this.

- **Super Mario Bros. Wonder on AMD graphics (Windows)** should no longer
  stop within a minute of the title. A compute pass from the world map on
  read a colour image (R32_SFLOAT, and later an RGBA8 one) with a shadow
  sampler, which Vulkan allows on depth formats only; on an RX 9070 XT
  this most likely lost the GPU, as Breath of the Wild's shadow map did on
  the same card. Wonder now reads those through depth copies (as Breath of
  the Wild does), and where no depth copy can be made (RGBA8) or no
  texture is bound, through a depth stand-in. AMD on Windows only
  (SWRC_DEPTH_TWINS=1 forces it elsewhere, SWRC_NO_DEPTH_TWINS=1 turns it
  off); nothing changes on NVIDIA or the Steam Deck. Not tested on an AMD
  card (we have none on Windows): AMD players, please tell us if it works.

- **Less input delay with a controller.** Controllers are read every 2 ms
  instead of once per screen refresh (once per frame on the Steam Deck and
  Linux), the on-screen stats no longer make the whole picture go through
  the processor, and each frame skips one full-size copy on its way to the
  screen. Animal Crossing with the 60 fps mod on a PC: a press reaches the
  game in about 7 ms instead of 12-14 ms (60 Hz, more on a 30 Hz screen,
  about 2-3 ms less on a 180 Hz screen), and a frame reaches the screen
  about 6 ms sooner with stats on screen (about 2 ms without).

- **Mario Tennis Aces** and other games that draw from several threads:
  - Recording GPU commands on several threads at once no longer queues up
    behind one lock: each command buffer's recording has its own, texture
    and device queries take none, and small images let go of are kept by
    shape for the next image made like them. The camera cuts in a match
    (five slow frames) add up to about 350 ms instead of 410 ms on a PC,
    425 instead of 480 on a PC held to 2 cores, and 745 instead of 860 on a
    Steam Deck.
  - Old command lists are freed in batches (the game's thread wakes the
    freeing thread once per 64 lists instead of once per list). A batch
    also goes once its lists hold room for 4096 commands, so the waiting
    lists don't keep memory busy: without that, Unicorn Overlord on a Steam
    Deck used about 450 MB more (3.3 GB instead of 2.8 GB) in our test
    builds.

- **All games** (Prepare again to get it): recompiled code does vector maths
  faster. Reciprocal square root estimates come from a table instead of a
  search loop (about 40 times faster each), fused multiply-adds no longer
  call the C library for each lane, and a function keeps the guest's
  registers in host registers across its memory stores. Mario Tennis Aces'
  stadium zoom: slow frames add up to 0.9-1.4 s instead of 1.4-1.9 s on a
  PC held to 2 cores; Steam Deck 3.3-3.6 s instead of 3.4-4.2 s. The 0.1 s
  pauses at its camera cuts stay: most of that time is spent outside the
  game's own code.

- **Game stats tell a lost graphics card apart.** When the graphics driver
  lost the GPU, the report said "homeport stopped" (as if Homeport's own
  program had failed); it now says "graphics card lost". A crash outside
  the game's own code also names which part of Homeport was at work, from a
  fixed list (graphics, sound, start-up, files, input, other), so we know
  where to look. docs/privacy-stats.md says so; nothing else sent changes.

- Developers: the code passes the public build's lint check (cargo clippy)
  again; it had failed there since 0.4.18.

## 0.4.20 (2026-12-29)

Two new games, OpenCourse World for Super Mario Maker 2, a new way to aim
in the Super Mario Galaxy games, and fixes (many of them for AMD graphics
and the Steam Deck). As always with new games: we played the start, and
players find the rest. Please tell us how far you get in the game's
channel.

New games (they need the update named here; Homeport checks it at
Prepare):

- **Pikmin 4** (2.0.1). An early look, tested on Windows from the title
  through the opening story into the start of Olimar's prologue in the
  house (the first Pikmin, whistling them, the Voyage Log, the green
  fence), with the autosave and Continue (on the 2.0.0 update; on 2.0.1
  from that autosave into the prologue, 16 minutes at 30 fps on our PC).
  The Windows blue screens after about ten minutes are fixed (see below).
  Its shaders are translated while you play, so expect short hitches the
  first time things are drawn. The tutorial videos sometimes show a black
  box, and rarely the dialogue under the first one doesn't go on (quit
  and Continue). The rest of the prologue, the Rescue Corps with Oatchi
  and the Steam Deck aren't tested yet; please report how far you get.
- **Theatrhythm Final Bar Line** (1.0.5; the add-on packs are optional).
  Tested on Windows at 60 fps: the opening, the title, Series Quests
  (unlocking Final Fantasy II, Edit party), the tutorial's music stages, a
  whole Final Fantasy II song to its end, and progress kept after a
  restart. After unlocking your first title, press + (Edit party) and
  pick at least one character before selecting it, as the tutorial's
  arrow shows. Rarely (about one start in ten in our runs) it crashes
  while loading, before the title: if it crashes at start, start it
  again. Not tested yet: other songs and series, Event stages, Music
  Stages, the Steam Deck.

New:

- **Super Mario Maker 2: OpenCourse World** (early support: browsing and
  playing tested; uploads, likes and comments not tested yet).
  OpenCourse World (opencourse.world) is a fan-run stand-in for Course
  World, not run by Homeport or Nintendo. Turn it on on the game's page,
  under **Advanced** > **OpenCourse World** (off by default): import your
  own ocw-config.json from its website and tick the box. No Prepare
  again. Only OpenCourse World's server is reached, its certificate is
  checked, and your token never goes into logs or problem reports.
- **Advanced is on the game's page:** 60 fps, OpenCourse World, the
  game's language and mods are now at the bottom of a game's page (closed
  until you open it; a quiet line says what it has). In full screen, the
  game's menu has **Advanced: …**, which opens it. Before, it was only
  reachable through More > Updates, DLC, prepare again.
- **Super Mario Galaxy, Super Mario Galaxy 2 and Super Mario 3D
  All-Stars' Galaxy:** the star pointer no longer shares the right stick
  with the camera (pushing it to aim also turned the camera, and where
  the camera can't turn the game played its "camera locked" sound). The
  pointer now follows a real motion sensor: the Steam Deck's own, or on a
  PC a controller with one (DualShock 4, DualSense, Switch Pro
  Controller) through SDL 3, which now comes with Homeport for Windows
  (SDL3.dll, zlib licence). The mouse and a finger on the Steam Deck's
  screen aim it too. With no motion sensor (an Xbox controller, say),
  hold L and use the right stick to aim; otherwise the right stick is the
  camera only.
- **Game stats question in Steam Deck Game Mode.** A player who only
  starts games from Game Mode never saw Homeport's window, so was never
  asked whether to share game stats (and nothing was sent). Now the first
  game started there asks the same question, with the same words, before
  the game starts: A for yes, B for no, X for not now, Y to see exactly
  what is sent (a touch works too). It asks only until it gets an answer,
  at most twice in all, and after "Not now" not again for two weeks. An
  answer here or in the window counts for both. Nothing is sent without
  a yes.
- Save sync: renaming a save now carries the new name to your other
  computers at the next sync, whether you renamed it in Homeport's save
  list or in the list shown when a game starts. A rename alone is enough
  (no need to play first). If a save was renamed on both computers, the
  later rename wins on both. Works with linked computers and with a sync
  folder; a computer still on 0.4.19 keeps syncing as before but won't
  pick up new names until it updates.
- Each release now carries its supported-games table (the release file
  `homeport-support.json`). The shared warm-up and game stats server reads
  it, so games added in a release are no longer refused there ("Not
  sent: server refused", seen with 3D All-Stars).

Fixes:

- **Windows blue screens (DPC_WATCHDOG_VIOLATION) during long sessions**,
  seen with Pikmin 4: every audio output a game opened stayed alive with
  its thread after the game closed it. Pikmin 4 opened a new one about 13
  times a second, so after a few minutes thousands of threads each woke
  every 10 ms, one processor spent nearly half its time handling them,
  and after about ten minutes Windows stopped. A closed output now ends
  with its thread (threads stay under 100; 16 minutes without a problem).
  And Pikmin 4 no longer reopens its sound all the time: Homeport told it,
  every frame, that the sound device had changed (now two outputs in four
  minutes, and the sound plays smoothly).
- **Super Mario Maker 2:** scrolling Hot Courses (and other lists with
  makers' Miis) no longer freezes and crashes. A maker's Mii with a
  costume (a cap) needed a little more texture memory than the game had
  set aside, because Homeport aligned its textures more coarsely than the
  Switch; the last texture spilled into the game's free memory list. The
  same spill could damage course data just downloaded, which is a likely
  cause of the "corrupt data" messages in Endless Challenge.
- **Super Mario Maker 2** on the Steam Deck: in the Super Mario 3D World
  style, Mario lit up in a bright red, blue, green or white glow where he
  jumped, landed or skimmed water. Some of its draws read the picture
  they draw into; they now do it the safe way (as Super Mario Bros.
  Wonder does). Needs no new Prepare.
- **Super Mario Galaxy** (and Galaxy 2) on AMD Radeon graphics cards in
  Windows: after the opening, the level wasn't drawn and Mario looked
  broken. The game stores its models in compact number formats that
  AMD's own Windows driver can't read on newer Radeons; Homeport now
  reads them another way on any graphics card that lacks them. NVIDIA
  cards and the Steam Deck are unchanged. Needs no new Prepare.
- **Windows with AMD graphics** (seen on a ROG Xbox Ally X): when the
  picture didn't fill the window, a black blocky patch covered part of it
  (the save list too) and coloured blocks flickered over games. Clearing
  the window's black bars and drawing the picture could overlap on AMD;
  they now run in order. Needs no new Prepare.
- **Kirby's Return to Dream Land Deluxe** on AMD graphics: coloured block
  noise over the movies and stages. A few of its draws read the picture
  they draw into; they now do it the safe way (as Forgotten Land and
  Wonder do). Needs no new Prepare.
- **Super Mario 3D All-Stars on the Steam Deck: the launcher shows its
  whole picture.** The title and game menu were zoomed in on the top-left
  corner: the launcher draws its full-size picture in handheld mode too,
  and Homeport showed only the handheld-sized corner of it.
- **Super Mario 3D All-Stars on the Steam Deck: Super Mario Sunshine's
  Mario and seagulls are no longer torn across the screen** (and Super
  Mario Galaxy inside the collection gets the same fix as the standalone
  Super Mario Galaxy).
- **Super Mario 3D All-Stars on the Steam Deck: Mario's head on the Super
  Mario 64 title screen is no longer plain white.** Super Mario 64 keeps
  some of its textures in a format the Steam Deck's graphics chip can't
  read; Homeport now shows those textures in one it can. Needs no new
  Prepare.
- Animal Crossing: New Horizons 3.0.3 reaches its title screen about
  6 seconds sooner. While it loads, the game passes its play reports on
  and then waited half a second before checking that they had gone,
  13 times in a row. It now checks every millisecond.
- **Mario Tennis Aces**: the zoom over the stadium before a match is a
  little less rough. Its crowd is redrawn into small pictures some 1,400
  times a frame there; the barriers between those passes are now
  recorded with the pass before them (as in Breath of the Wild). Steam
  Deck: the zoom's slow frames add up to 2.9 s instead of 3.2 s; PC: 0.1 s
  instead of 0.3 s.

## 0.4.19 (2026-12-29)

A hotfix with one fix; nothing to Prepare again.

- **Super Mario Bros. Wonder** on the Steam Deck: courses were covered in
  coloured block garbage and the pillars filled with red blocks. Some of
  its draws read the picture they draw into; they now do it the safe way
  (as Kirby and the Forgotten Land does). Needs no new Prepare.

## 0.4.18 (2026-12-29)

One new game, sound for Ultra Street Fighter II, and fixes. As always
with new games: we played the start, and players find the rest. Please
tell us how far you get in #test-reports.

New game (it needs the update named here; Homeport checks it at
Prepare):

- **Paper Mario: The Thousand-Year Door** (1.0.1). Tested on Windows at
  30 fps: the title, a new file through the opening story, Peach in
  Rogueport and Mario's arrival in the harbor, the first Save Block,
  Continue from that save, and the first battle against Lord Crump, won.
  Not tested yet: the game without its update (1.0.0, so Prepare asks
  for 1.0.1 for now), action command timing, the rest of the game, the
  Steam Deck (players of emulators saw the sewers drawn black on AMD
  graphics, which the Deck has).

Fixes:

- **Ultra Street Fighter II: The Final Challengers has sound.** It had
  none at all: the game sends everything it plays through one sound
  effect, and Homeport read that effect's settings in the newer layout,
  so it silenced the whole mix. Its opening movie is still black (with
  sound) for about 30 seconds before the title.
- **Sound effects that games add to their mix (reverb, echo, mixing
  buffers) are now played.** Before, only the Aux effect ran and the
  others were left out (the sound was dry). In what we tested (Ultra
  Street Fighter II, Animal Crossing, Pokémon Shield, Smash, Kirby) the
  games send nothing through them in those scenes, so they sound the
  same; caves and halls in other games may now echo as on a Switch.
- **Mario Tennis Aces on the Steam Deck:** black and dark red boxes
  covered the top of the screen during and after a Special Shot (Peach's,
  Mario's and the others'). The glow of a Special Shot was so bright that
  the Deck's graphics chip stored it as "infinity", and the game's glare
  blur spread that into boxes. Values that big are now stored as the
  largest normal one, as the Switch does. After the update, Homeport
  prepares Tennis's shaders again before the next play (a minute or two).
- **Zelda: Breath of the Wild, white water:** ponds, lakes and rivers
  were flat bright white all over Hyrule, on the Steam Deck and on PCs.
  After a load the game draws each water type's colours into a tiny
  picture and reads them back a moment later; with the twenty other
  pictures it reads back, Homeport dropped some of those reads, and the
  ordinary water type kept white as its colour. Each read now lands, and
  the game waits for these tiny reads after a load, as it would on a
  Switch.
- **Offline network checks no longer stop a game.** Without a network,
  Homeport answered a game's "which network screen should I show?" with
  nothing, and the game opened a screen with a junk number instead. Mario
  Tennis Aces did that on every Online Play press and stopped at the
  ninth; Super Mario Maker 2, Smash and Civilization VII did it too. Now
  every game is told the network isn't available, as Groove Coaster and
  Kingdom Hearts already were.
- **Things seen for the first time no longer pop in (Animal Crossing and
  other games that draw into a high-range picture):** the first time
  something new came on screen, such as Animal Crossing's message bottle
  on the beach, it could be missing or only partly drawn for a moment
  (on the Steam Deck up to about a third of a second) while its shader
  was made for the game's picture format. It is now drawn at once with
  the shader it already has, and switched over when the made one is
  ready; the two look the same.
- **Steam Deck (Game Mode): ZR or ZL could stay held by the mouse.** A
  mouse button the game window still thought was down could hold ZR or
  ZL for good once the mouse was captured, so the controller's trigger
  never gave the game a new press. This is the likely cause of Pokémon
  Legends: Arceus ignoring "hold ZR to aim" until the Steam menu was
  opened and closed (that releases the mouse). The click that captures
  the mouse no longer shoots, and a controller press drops a mouse
  button that is still down. The log notes when the mouse is captured
  and released.
- **Game stats and shared shaders are sent however a game is closed.**
  Closing a game with the Steam button → Exit game (the usual way on a
  Steam Deck) ended Homeport together with the game, before it could
  send the session's stats (for players who said yes) and the shader
  keys it built (when sharing is on), or put the save into the sync
  folder. A small helper now starts beside each game, outside Steam's
  reach, and does that work once the game has closed; if it can't (the
  power went off), the next start of Homeport, a game or the background
  sync helper does it. A session nobody saw end is still recorded from
  the save files, as before. The usual limits stay: stats only with your
  yes, shader keys at most once every 30 minutes per game.
- **One progress bar for getting the graphics ready.** The shader step
  (Prepare's Shaders step, and the "Getting the graphics ready for a
  smooth first play" window before a game started from Steam) showed
  each of its parts with a bar of its own, so the bar filled to 100%
  five times (looking through the game's files, translating, the
  variants, packing, building the pipelines). Now there is one bar
  from 0 to 100% for the whole step, each part weighted by how long it
  takes, with the part at hand named beside it ("Building the graphics
  pipelines — 63%") and the time left for all of it. It never goes
  back, and shows 100% only when everything is done. The game's own
  start-up picture does the same for reading its shaders and the
  warm-up ("Getting the graphics ready: 63%").
- **Report a problem: Send to the Homeport team.** Next to Make the
  report there is now a button that sends the report straight to the
  team and shows a short code (like HP-7K3Q) to paste in your Discord
  post. Before anything goes out it lists every file in the report;
  the copy of your save is left out unless you tick the box. Game files
  and keys are never in a report. Reports are kept for 7 days.
- **Faster builds on 16 GB Windows PCs:** Prepare's build step now runs
  one compiler per processor thread there with clang-cl (it counted 2 GB
  of memory per compiler, so a 12-thread PC used only two thirds of its
  processor). gcc on Linux keeps the safer count; the Steam Deck and
  32 GB PCs are unchanged.
- **A little more headroom in busy scenes:** the game's lists of graphics
  commands are reused instead of made new each time (Animal Crossing
  with the 60 fps mod, walking: about 2% faster frames on our PC).

## 0.4.17 (2026-12-28)

One new game and fixes. As always with new games: we played the start,
and players find the rest. Please tell us how far you get in
#test-reports.

New game (it needs the update named here; Homeport checks it at
Prepare):

- **Super Mario 3D All-Stars** (1.1.4). Prepare converts the menu and
  all three games, so it takes longer than most (about 35 minutes and
  6.6 GB on our PC). Tested on Windows: Super Mario 64 from the menu
  through a new file into the castle at 30 fps; Super Mario Sunshine
  through the opening onto Delfino Airstrip at 30 fps (its own speed);
  Super Mario Galaxy from a file into the Star Festival at 60 fps, the
  file kept after a restart. In Sunshine's file select, walk Mario under
  a block, then press A. Not tested yet: Super Mario 64's courses and
  saving, everything past the first areas, the Steam Deck.

Fixes:

- **Super Mario Galaxy and Super Mario Galaxy 2 on the Steam Deck:** Mario,
  the Toads and other moving characters were torn into huge stretched
  shapes across the screen in play, and long lines ran from them. The
  game picks each vertex's matrices from one of four buffers; AMD's
  graphics chips (the Deck's) used the first vertex's buffer for a whole
  group of vertices unless the shader says the choice varies, which the
  console's NVIDIA chip doesn't need. Homeport now marks those choices
  in the game's shaders. Checked on our Deck in the Star Festival
  (walking, turning the camera) at 60 fps, and on Windows.
- **Importing a save is one step:** in step 4 "Your save", picking a save
  (one Homeport found, a folder or .zip you choose, a path you paste, or
  a folder dropped on the window) imports it at once; there is no second
  button. During a Prepare it waits and imports when the Prepare is done.
  Homeport finds saves in more places: yuzu, Eden and Citron save
  folders, Ryujinx (including Animal Crossing's, which Homeport missed
  before), Checkpoint and JKSV folders, and .zip files. A save of another
  game is still refused, the save you had is backed up first, and save
  folders that were changed by hand are put in order instead of failing.
- **Importing an Animal Crossing save from an emulator now creates a
  profile for your islander, so the island loads instead of a new one.**
  The islanders are tied to the emulator's user, so Homeport adds a
  profile for each one (with their name) and tells you which name to
  choose at "Who's playing?".
- **Prepare no longer runs a 16 GB Linux PC or handheld out of memory
  on one big file** (a ROG Ally with gcc, Animal Crossing): Homeport was
  closed by the system halfway through the build. A file too big for the
  machine's memory at full optimisation is now stopped in time and built
  with lighter optimisation instead, and later Prepares of the game start
  it that way. Only those few files change; machines with enough memory
  build as before.
- **Prepare's console fonts step with keys and firmware from different
  places:** when your keys were older than the firmware Homeport found
  (for example keys from one emulator, firmware from another), or a keys
  file was updated by hand, the fonts step failed with "firmware needs
  newer keys". Homeport now also uses the keys that sit beside the
  firmware, works out missing keys from the ones you have, and names the
  firmware folder it used if it still fails.
- **Starting a newer Homeport while an older one is still open** used to
  bring the old window to the front, which looked as if the update had
  failed. Homeport now says an older version is open and offers to close
  it and open the new one (not while a game is being played from it).
- **Mario Tennis Aces on the Steam Deck:** a little smoother between
  menus and matches. Homeport took one picture format the game asks for
  in every match as "out of graphics memory" and kept throwing textures
  away, which then had to be loaded again. The long pause when a court
  loads is the game unpacking its files and is still there.
- **A little more headroom in busy scenes on Windows** (seen in Animal
  Crossing with the 60 fps mod): Homeport hands the graphics card its
  work in bigger pieces, as it already did on Linux, and records the
  game's drawing commands with less copying. On our PC the graphics
  thread does 5 to 8% less work; frame rates on a fast PC hardly change,
  slower PCs gain more.

## 0.4.16 (2026-12-28)

Four new games, and a few fixes. As always with new games: we played
the start of each one, and players find the rest. Please tell us how far
you get in #test-reports.

New games (each needs the update named here; Homeport checks it at
Prepare):

- **The Legend of Zelda: Tears of the Kingdom** (1.5.0). Tested on
  Windows at about 30 fps: the opening with Zelda, Great Sky Island,
  Ultrahand (pick up, move, stick together), saving and continuing.
  Preparing it takes a while: about 22 GB of disk space, and on our PC
  20 minutes to copy the game and an hour to build its code. It needs a
  lot of memory (16 GB or more recommended). Not tested yet: the Steam
  Deck, the surface and the Depths.
- **Ultra Street Fighter II: The Final Challengers** (1.1.1). Tested on
  Windows at 60 fps: the title, a full Arcade fight, Versus with a second
  player, the pause menu, the Options, and options and progress kept
  after a restart. Online play isn't available. Not tested yet: the rest
  of Arcade, Buddy Battle, Way of the Hado (motion controls), the Steam
  Deck.
- **Super Mario Maker 2** (3.0.3). Tested on Windows at 60 fps (short
  dips at loading screens): Course Maker (placing blocks and playing the
  course), Story Mode's opening and its first job, saving and continuing.
  At the title, press **L + R** together, as the game asks. Course World
  and sharing courses need Nintendo's servers and don't work (Course
  World goes back to the title screen, no crash). Not tested yet: World
  Maker, later jobs, two players, the Steam Deck.
- **Splatoon 3** (12.0.1; the Inkopolis and Side Order add-ons are
  optional), offline only: online play, the lobby and Splatfests aren't
  available. Tested on Windows at about 60 fps: making your character
  and the Splatlands tutorial up to its "look left and right" lesson, 19
  minutes without a crash. Swimming in ink and climbing inked walls work.
  The game aims by tilting the controller; on a pad without a motion
  sensor the right stick tilts it. Not tested yet: the end of the
  tutorial (the game saves only there), Splatsville, Hero Mode and the
  Steam Deck.

Fixes:

- **Mario Tennis Aces: may fix the court turning black after a Special
  Shot or Zone Shot.** Aiming one reads the controller's motion sensor,
  and Homeport sent this game no motion readings at all. Now every
  controller reports a sensor held still (aim with the stick). We
  couldn't make the black screen happen on our machines, so we don't know
  yet whether this was the cause: if it still happens to you, please send
  your log.
- **Skyward Sword HD: voices and sound effects no longer play at the
  wrong pitch** (Link's voice too high when he runs and rolls, many sound
  effects off). The audio renderer mixed up two of a sound's playback
  flags, so it ignored the pitch of voices marked a certain way, and
  Skyward Sword HD marks all of its voices so. Sound from games whose
  audio runs at 32 kHz is also converted to 48 kHz more cleanly (less of
  a harsh, "robotic" edge).
- **Skyward Sword HD: on the Steam Deck (handheld), buttons were ignored
  and every press froze the game for a moment; fixed.**
- **AMD Radeon: likely fix for "the graphics card stopped working"
  crashes early in Breath of the Wild and Super Mario 3D World.** Homeport
  now tells the graphics card which drawing program comes next before
  handing it that program's resources; AMD's Windows driver lost the card
  when they came the other way round.
- **Steam Deck: builds on "This Deck" never finished when Homeport was
  started from Konsole** (the compiler's launcher was paused by the system
  waiting for keyboard input). Compilers now get no input, and a compiler
  that's quietly finishing is no longer restarted.
- **Textures with HDR compression** (ASTC HDR) show their colours instead
  of magenta, in any game that uses them.
- Behind the scenes: NVN events (a way games check how far the graphics
  card has got) now work instead of always answering 0; a graphics memory
  pool that a game makes again, larger, at the same place is picked up
  again instead of being copied in full for every draw; and a setting for
  testers, `SWRC_STALE_LISTS=<frames>`, frees command lists a game hasn't
  used for that many frames (off unless you set it).

## 0.4.15 (2026-12-28)

A small fix release: no new games. It fixes a failed build on the Steam
Deck, two-player games on the Steam Deck, and a grey screen for game
folders with Japanese (or other non-English) letters in their name.

What is fixed:

- **Steam Deck with "Compile on: My PC": Prepare no longer fails at the
  very end.** After hours of building, one small file failed with
  "invalid conversion between vector type '__m64'" (in mmintrin.h). The
  Deck and the PC used different versions of the compiler, and one of
  Homeport's own files used a part of it that changed between them. That
  file no longer needs it, and if the PC's compiler ever refuses a file
  again, the Deck now compiles that file itself instead of stopping the
  whole build. Who it affects: Steam Deck players who let a PC help with
  Prepare. If your build failed this way, press Prepare game again after
  updating: the files that were already built are kept.
- **Steam Deck with a PC helping: Prepare is much faster.** On some
  SteamOS versions Homeport couldn't see the compiler working on the
  Deck, so it stopped nearly every file after 5 minutes and sent it to
  the PC to start again (the log said "1 s of compiler time, 300 s on
  the clock"). Homeport now sees the compiler properly, and once one file
  turns out too slow for the Deck, files that big and bigger go straight
  to the PC.
- **Two or more players on the Steam Deck (Game Mode).** In Game Mode
  Steam gives every controller the same name ("Steam Virtual Gamepad"),
  so Homeport mixed them up: player 2 kept dropping back to "press a
  button", and both controllers shared one set of settings. Each
  controller now keeps its own player and settings, the Connect
  controllers screen names them apart ("Steam Deck controls", "Xbox
  controller", numbered when two are alike), a controller that drops out for a moment keeps its
  place for 5 seconds, and a controller no longer shows up twice.
- **Mario Tennis Aces with two or more controllers in handheld mode:** the
  "Connect controllers" screen kept popping up every few seconds, in menus
  and in matches. Now only the controllers you chose there stay
  connected, as on a console, and the screen stays away.
- **Game folders with Japanese or other non-English letters in their
  name (Windows): grey screen with music.** Golf Story in a folder named
  "Golf Story ゴルフストーリー" played its music over a grey picture,
  because Homeport's shader translator got the folder's name garbled and
  couldn't make any of the game's shaders. Names in any language work
  now (accents and emoji too). No need to prepare the game again or to
  rename the folder.

Also new (for helping with bug reports):

- **GPU trail, for "GPU lost" / "GPU page fault" crashes:** set
  `SWRC_GPU_TRAIL=1` and the log names the last draws the graphics card
  was working on when it gave up, with their shaders and buffers (with
  AMD's markers on Radeon cards). It is off unless you turn it on, and
  changes nothing when off. We may ask AMD Radeon players who see Breath of
  the Wild stop on a "GPU page fault" to run with it. `SWRC_AMD_LIMITS=1`
  (for testing on other cards) uses AMD's buffer sizes.

## 0.4.14 (2026-12-27)

Two new games, Homeport and your games in your language, and a sign
when a game builds shaders while you play.

What is new:

- **New: Kirby's Return to Dream Land Deluxe** (1.0.0, the game without
  an update; updates aren't tested yet, so Homeport prepares the game
  alone). Tested on Windows at 60 fps (a few short dips to about 50 in
  Stage 1-1): the opening movie, the online
  question, creating a file, the story's opening, the Cookie Country map,
  the start of Stage 1-1 and Lor Starcutter, with saving and continuing
  after a restart. Its shaders are made at Prepare (all 954 our play
  used), so a first play doesn't stutter where we played; elsewhere a new
  effect can still hitch the first time. Good to know:
  - When the game asks "Would you like to connect online?", choose
    **Don't Connect**: online features aren't available (Connect shows a
    note and asks again).
  - Not tested yet: later levels, bosses, Merry Magoland, Magolor
    Epilogue, two or more players, and the Steam Deck. Please report what
    you find.
  - One very large part of the game's code (it runs once at the start) is
    built without optimisation, so Prepare doesn't spend half an hour on
    it.

- **New, in progress: Golf Story** (with its 1.0.1 update). 60 fps on a
  PC, from the title through a new Story file's opening to the first
  shots of golf, and continuing it. A new save starts in English, or in
  Japanese or Chinese when that is Homeport's game language: this release
  of the game always started in Japanese, whatever the console's language.
  The Steam Deck isn't tested yet.

- **Game language.** Choose the console's language for every game (Set
  up page, or the full-screen menu), or one per game (Advanced on the
  game's page, or the game's menu in full screen). Games that follow the
  console's language start in it, or in the closest language they have,
  as on a Switch. English (US) stays the default.

- **Homeport in your language.** Homeport's window and full-screen menus
  are now in German, French, Spanish, Italian and Portuguese (Brazil),
  following the same Language setting (now called **Language**), or the
  computer's language on a first start when it's one of these.
  **Homeport's words** sets Homeport's own language apart from the games'.
  Logs, Copy details, problem reports and support codes stay English.

- **New: "Building shaders…" at the top of the game.** When a game makes
  new shaders while you play (the moments that can hitch, or where some
  graphics are missing for an instant), a slim strip at the top of the
  picture says so, with how many have been made; it goes about a second
  after the work stops. It doesn't show for a single quick shader, nor for
  shaders already in the game's shader cache. Turn it off in the in-game
  menu (F1, or − and + together): Graphics > Show shader building. It
  takes nothing from the game: no waits in the game's graphics work, drawn
  only by the window.

What is fixed:

- **Zelda: Breath of the Wild on AMD Radeon RX 9000 (Windows): a likely
  fix** for the game stopping about a minute in, right after the
  opening's bright light ("GPU page fault"). The game samples its shadow
  map in a way Vulkan only allows on depth images; on AMD graphics under
  Windows Homeport now samples a depth copy of it instead. Not confirmed
  on an RX 9000 card yet: please tell us. Nothing changes on NVIDIA or
  the Steam Deck.

- **"Getting the graphics ready" no longer sits at 0% or 100%.** The
  one-time shader step before a first play (started from Steam, in full
  screen or in the window) now names each part ("Looking through the game's
  files for shaders", "Preparing the game's shaders", "Packing the shaders",
  "Starting the graphics driver", "Building the graphics pipelines", "Saving
  the graphics driver's cache"). A part without a count, or one still
  working after its count is done, shows a moving bar and its seconds, and
  the Steam window shows the time so far. The 0% was a Homeport bug: the
  window dropped every progress line whose part has a name of more than one
  word, so the bar never moved while the game's files were read (almost 4
  minutes for Mario Tennis Aces on a Steam Deck) and stayed at 100% through
  the shader variants. The file scan is now one bar instead of starting again
  at 0 for each kind of file, and Mario Tennis Aces' archives are read on
  several threads (PC: 15 s → 5 s). The biggest wait was
  uncounted: after the pipelines reached 100%, the graphics driver still
  compiled every shader as a library (Mario Tennis Aces on a PC: 2 min 23 s
  at 100%). That work is now in the bar, and all processor threads help
  once the pipelines are done. The whole step is faster too: Mario Tennis
  Aces on a PC went from 4 min 4 s to 2 min 52 s (pipelines 151 s → 96 s,
  shader packing 8.4 s → 2.6 s).

- **Mario Tennis Aces on a Steam Deck: fewer freezes and sound cuts, and
  a sharper match.** Most of the freezes came from big writes to the SD
  card during loads (the graphics cache and the shader step's files);
  these now wait for quiet moments, run in the background, and the shader
  step finishes writing before the game starts. The sound on Linux has a
  bigger buffer, so a busy moment no longer cuts it. At 150% scale the
  match no longer drops below its normal picture size. Tennis doesn't need
  to be prepared again.

## 0.4.13 (2026-12-27)

New games, and fewer first-play hitches in three more. (The Windows
compiler fixes and Bowser's Fury's handheld speed came in 0.4.12,
which is already out.)

What is new:

- **New: Super Mario Galaxy and Super Mario Galaxy 2** (the 2025 Nintendo
  Switch releases), each with its 1.3.1 update (needed). Both play at 60 fps
  on a PC with sound. Tested: the title, the file select, a new file, the
  storybook opening and the first level (the Star Festival in Super Mario
  Galaxy, the walk to the castle in Super Mario Galaxy 2), saving and
  continuing. On a Steam Deck, Super Mario Galaxy 2 starts and reaches
  its file select at 60 fps (a short check). Later levels haven't been
  played by us yet: please tell us how far you get. Good to know:
  - The star pointer is on the right stick (R puts it back in the middle).
    The right stick also turns the camera, so in play the pointer moves
    with it for now.
  - Every start shows "Initializing system..." for a few seconds while the
    game sets up its graphics (up to a minute the very first time).
  - The game's movies haven't been tested and may not play.
  - Scenes the game draws at a lower resolution (the storybook level) fill
    the screen.

- **New: Xenoblade Chronicles 3 on a PC** (update 3.0.0; tested with the
  Expansion Pass). On Windows it plays at 30 fps with sound from a new game
  through the opening movie and the first events into the first battle
  tutorial, with the lighting right and every character whole. Saves made
  on the Switch (game version 1.3.0, with DLC) load: the load menu lists
  them with their pictures, a save loads into the world at 30 fps, and
  saving and continuing work. Prepare makes its shaders from the game's and
  each DLC's archives: 29,461 ahead of play (on a PC with an empty cache
  about 9 minutes and 1.4 GB). Known: the picture of a save made in
  Homeport is black.
  - **Steam Deck: a short check only.** A save loads into the world there
    (21 to 30 fps, about 2 GB of graphics memory). Longer play on a Deck
    hasn't been tested yet: please tell us how it goes. (Before a fix in
    this version, the world's first frames filled the Deck's graphics
    memory, over 7 GB, and the game was stopped.)

What is fixed:

- **Metroid Dread, Civilization VII and Unicorn Overlord: shaders are
  made ahead instead of while you play.** Prepare found none of these
  games' shaders (each keeps them in files of its own, in a form Prepare
  didn't read), so every one was built the first time the game drew with
  it: a short freeze, or things appearing late, on a first play. Prepare
  now reads them (Dread 1,010, Civilization VII 481, Unicorn Overlord
  1,725; about half a minute each on a PC) and builds the graphics
  pipelines of our own play ahead (196, 124 and 340). In our tests on a
  fresh setup, the first two minutes of Dread built 85 shaders in play
  before and none now, Unicorn Overlord's opening and first battle 84
  before and none now, and Civilization VII's start up to the main menu
  31 before and none now. The shader caches are small (34 to 85 MB).
  Homeport runs the shader step of these games once more before your
  next play.

## 0.4.12 (2026-12-27)

A required update, for preparing games on Windows.

- **A required update no longer stops you playing.** When an update is
  required, Homeport asks for it when you press Prepare (Update now,
  Update later or Cancel), not when it starts. Games you have prepared
  play as always, with an "Update available (recommended)" line.

Fixes:

- **Windows: a new PC gets the fast compiler.** On a PC where Homeport had
  just installed Microsoft's Build Tools, setting up its own fast compiler
  could fail ("'string.h' file not found"), and the game was then built
  with Microsoft's compiler, which takes several times as long and far
  more memory. Homeport now gives its compiler the folders Microsoft's
  compiler uses when it doesn't find them by itself.
- **Windows: one file can no longer fail a Prepare.** With Microsoft's
  compiler, a big game (Luigi's Mansion 3) could fail after an hour and a
  half with "out of memory" on a PC that had plenty: many compilers ran
  into Homeport's own memory limit together, one of them fell over, and
  its second try right then failed too. Such a file is now built again on
  its own after the others, the last time without the limit, and files are
  no longer built without optimisation just because the compilers were
  short of memory together (so the game runs as fast as it should).
- **Windows: a file built on its own can't hold up a Prepare for long.**
  It now goes to lighter optimisation after the same time limit as the
  others, instead of compiling for as long as it takes.
- **A Prepare that is working no longer looks stuck.** While the count of
  compiled files sits still (big first files, especially on a Steam Deck),
  the progress says what is compiling and for how long, and that Homeport
  is still working. No time-left guess before a few files are done.
- **Bowser's Fury no longer runs too fast in handheld mode.** It now plays
  at 30 fps with normal game speed, like on the Switch.

## 0.4.11 (2026-12-27)

What is new:

- **amiibo page in Homeport.** Manage your amiibo from Homeport itself:
  **amiibo** in the window (under Profiles) or in the full-screen menu
  (works with a controller). It lists your amiibo by figure name and
  series, adds dumps you choose (checked first: a file that isn't an amiibo
  dump isn't copied, and you're told why), removes them to the Recycle Bin
  after asking, opens the amiibo folder, and shows whether your
  `key_retail.bin` was found, with **Choose key file…** to copy it in. The
  key's contents are never shown or sent. Each amiibo has a little
  picture: your own (a .png, .jpg or .webp with the same name beside the
  dump), else the toy's picture from AmiiboAPI's collection on GitHub, fetched
  only for the amiibo in your folder and kept for next time ("Show amiibo
  pictures" on the page turns this off: then nothing is downloaded), else
  a figure Homeport draws itself in the series' colours.
- **In-game amiibo list shows names.** F1 > Game > amiibo lists figures by
  name and series instead of file names, marks the one on the reader, and
  says in one line when there's no `key_retail.bin` (the game sees which
  amiibo it is but can't read or save its data).
- **Link Homeport to Discord (optional).** If a build fails or a game
  crashes, we see whose it is and can message you on Discord with the fix,
  so you don't have to write a report. You can ask to be told when the fix
  is out, and help is faster because we already know your device and what
  went wrong. Open the new **Discord** page (in the window's left side, or
  Menu > Discord with a controller), press **Link this device**, and give
  the code to the Homeport bot on our Discord (`/link CODE`, or the
  buttons in #link-your-homeport). Link as many devices as you like (PC,
  Steam Deck, laptop). Unlink any time on the same page or with `/unlink`:
  the link is deleted. Linking needs game stats on, and is off unless you
  do it. What it changes for your privacy: docs/privacy-stats.md.
- **One short welcome instead of several boxes.** What Homeport asks at
  its first start (where to keep games, game stats, Discord) and after an
  update (what's new, plus anything not answered yet) now comes one step
  at a time, with "Step 2 of 3" and Skip. Nothing is asked twice. The game
  stats question and what an answer means are unchanged.
- **A game's window says what it is doing until its first picture.**
  Under the game's name it now says "Starting…", "Setting up the
  graphics…", or, while the graphics are being made ready, how far that is
  ("Getting the game ready for its first play: 1,234 of 5,000 (about 2
  min)…", with a bar) and that only a first play takes this long. Before,
  it said only "Starting" for as long as the start took, which looked like
  a hang on a slow first start, and after three minutes the window went
  black; now the picture stays until the game draws, and for as long as
  that work goes on. A start that takes more than 15 seconds with nothing
  to count shows its seconds ("Starting: 25 s…"), or how much of the game
  it has read ("Loading the game: 1.1 GB read…"), so there is always a
  number that moves.
- **Game stats (if you said yes) note how far a start got:** one word
  from a fixed list ("window", "graphics setup", "shader step", …) and
  the seconds, so that we can see where starts that never showed a
  picture were when they were closed.
- **Windows: the game's picture goes to the screen through the graphics
  card (Vulkan), not through a copy made by the processor.** Games that
  are limited by the processor run a little faster at high resolutions:
  Animal Crossing with the 60 fps mod at 1440p gained about 10% on our
  PC. Tested on an NVIDIA card only. If it can't be set up, Homeport
  draws as before.

Prepare game fails less often (from the anonymous game stats: the failures
that were Homeport's, not the player's files):

- **Windows: the automatic C++ Build Tools setup tries more before it
  gives up.** When another installer is running it waits and tries again
  (up to five minutes) instead of stopping. When the download fails it
  tries once more, and Microsoft's installer is fetched with Windows' own
  downloader when curl can't (a proxy). When winget fails, Microsoft's
  installer is used directly. When Build Tools or Visual Studio are
  installed without the C++ compiler or the Windows SDK ("the installer
  finished, but the compiler still doesn't work"), Homeport now adds
  exactly those two parts itself. The Windows prompt is started by
  Windows directly, no longer through PowerShell (which some PCs
  restrict). A system drive with too little room is said before the
  installer starts, with the numbers.
- **The disk space check counts the compiler.** On a PC without a
  compiler, the room Microsoft's Build Tools take (about 8 GB on the
  system drive) is part of the first check; it used to be found out
  hours later, when the game's files no longer fit.
- **A Prepare that stopped carries on where it stopped.** Pressing
  Prepare game again after a failure (or after closing Homeport) no
  longer copies the game's files and converts its code again when they
  are unchanged: it goes on with the step that failed. A Prepare that
  finished starts from the beginning, as before.
- **Steam Deck and other SteamOS devices: a build that carries on no
  longer compiles everything again.** Homeport rewrote its compiler
  launcher at every Prepare, which made the build take it for a new
  compiler.
- **Steam Deck: a compiler box that can't be made no longer stops
  Prepare.** A Steam Deck's Prepare could stop at the compiler step in
  under a minute with "no C compiler", and work when tried again later
  (game stats, 0.4.10). Now the box is tried again after a short wait
  (a connection or a Podman not ready yet), and when it still can't be
  made, or distrobox isn't there at all (Steam started Homeport inside
  one of its runtime containers, with a compatibility tool forced on the
  shortcut), Homeport sets up its own small compiler instead: a 57 MB
  download into its own folder (Zig's clang, checked against its
  checksum; about 420 MB in `~/.local/share/homeport/tools`), with no
  Podman and nothing installed on the system. A Linux PC with no compiler
  and no distrobox gets the same instead of "install a compiler". A box
  that works is used as before. Only when neither can be had does Prepare
  stop, saying what each said; game stats count that as a failed setup,
  no longer as "no compiler".
- **SteamOS: the compiler box setup tries again.** A package server that
  doesn't answer is asked a second time; when Docker Hub turns the
  download away, the same Ubuntu image comes from a second source; a box
  left broken (a setup that was stopped, a system update) is removed and
  made anew once. When it still fails, the message has distrobox's own
  last lines.
- **Files in the wrong place are put right.** An update chosen as DLC, DLC
  chosen as an update, the update chosen as the game with the game among
  the extras, or the base game chosen twice: Prepare uses each file for
  what it holds and says so, instead of stopping. Updates and DLC whose
  kind Homeport's window can't tell from the name are passed on and
  sorted the same way.
- **The console's fonts are taken before the game's files are copied**, so
  firmware that can't be read stops Prepare in seconds, not after the
  long copy.

What is fixed:

- **A build that runs out of memory now recovers by itself instead of
  failing** (a Steam Deck's Animal Crossing 3.0.3 build stopped after
  almost five hours with "compiler failed", free memory at 0). Homeport
  already started fewer compilers when memory was short, but did nothing
  once the ones already running had filled it. Now:
  - when free memory stays almost at zero for three seconds, the compiler
    started last is stopped, its file waits until there is room again,
    and one compiler fewer runs for the rest of the build;
  - a compiler that is killed by the system, or fails while memory is
    short, is no longer taken as an error in the game's code: its file is
    built again on its own after the others, with the same optimisation;
  - a compile that fails without the compiler saying anything about the
    code (on a Steam Deck: the build container had stopped, or its tools
    couldn't start the compiler) is tried again, after starting the
    compiler once by itself, instead of failing every file after it;
  - the last step (linking) is run once more if it stops for memory;
  - if all of that still isn't enough, Homeport runs the Build step again
    by itself, up to twice, with fewer compilers; what is already built
    is kept, so it goes on where it stopped;
  - only then does it stop, and it says "ran out of memory" with what was
    free and what to do (close other programs, more swap), not "compiler
    failed, cause unknown". Game stats report it as "out of memory".
  The next Prepare of that game also starts with fewer compilers.
- **Linux and Steam Deck: the pieces of Animal Crossing 3.0.3's two giant
  code files no longer cost five extra minutes each.** They were first
  compiled at full optimisation, which takes about ten minutes of
  compiler time a piece on a fast PC, stopped at the five-minute limit,
  and built again lighter: 66 times. They now start with lighter
  optimisation, as on Windows since 0.4.7.
- **Steam Deck: a compiler that Homeport stops now really stops.** The
  compiler runs in the build container, and stopping it from outside (at
  the five-minute limit, or to free memory) only ended Homeport's side of
  it: the compiler went on in the container for up to an hour, holding
  1 to 3 GB that Homeport counted as free, beside the lighter try of the
  same file. So the memory fixes above freed nothing on a Steam Deck,
  and the stopped compiler could finish later and overwrite the lighter
  file, which made the next Prepare compile that file again. Every
  compile is now stopped with all of its processes, wherever they run
  (also with Homeport's own portable compiler, and on Windows a compiler
  that runs a second process), and Homeport waits until they are gone
  before it starts the next one.
- **Steam Deck: the compiler's own time is seen.** It read as "1 s"
  there, so every file was judged by the clock: a file that only waited
  for its turn on a busy Deck was built with lighter optimisation.
- **The log says what the compiler said when it crashes.** "The compiler
  crashed: building it again with -O0" is followed by how it ended (exit
  code or signal) and its telling lines, so a compiler bug, a kill and a
  launcher's error can be told apart. (Twelve pieces of Animal Crossing
  3.0.3 are built without optimisation on Linux for this reason: clang
  18.1 itself crashes on one function in each, in its instruction
  scheduler or its register allocator.)
- **Calmer build messages.** A file that compiles slowly now says "is
  taking a long time, so it's being built with lighter optimisation. The
  game will still work", on a Steam Deck too (it said "rebuild when the PC
  is quiet"), and the build log no longer shows a "Compiler family
  detection failed" warning right before the compiler Homeport found.
  Nothing had failed.

- **Homeport no longer makes a deleted games folder again by itself.** A
  new copy of Homeport without "Keep Homeport's settings in its own folder"
  ticked reads the settings of the copy you had before, with its games
  folder. If that folder was gone (deleted, moved, or on a drive that
  isn't connected), Prepare quietly made it again and put the game there.
  Now Homeport says that the folder isn't there any more and asks where
  games should go: a drive, a folder you choose, the folder next to
  Homeport, or the old folder again. Until you answer, new games go in
  the folder next to Homeport. (A games folder that moved next to
  Homeport is still found by itself, as since 0.3.9.)
- **Tokyo Mirage Sessions #FE Encore: the story does go on past Daitama
  OBS.** Our notes said Tsubasa doesn't appear and the story stops before
  meeting her. That was wrong, and nothing in Homeport had to change: she
  stands in the audition queue behind a railing, and you reach her by
  going around the queue, as on a Switch (right along the railing to its
  end, up the corridor, around the end of the queue and back along its
  other side until "Talk" appears). Tested with 0.4.10 itself: the walk,
  talking to her and choosing an answer, the audition and the attack,
  the darkened Daitama OBS and its gate, the first steps in the
  Idolasphere, saving, and continuing from those saves. Also checked the
  way a player gets it: prepared from the dump with 0.4.10 as released
  (about 20 minutes on our PC), then played along the same route. First
  battle not yet tested, please report: nothing from the first battle on
  has been played here. The compatibility page now says how to find her.
- **Mario Tennis Aces: the first match no longer stops to build shaders.**
  Prepare now reads the game's compressed model and effect archives,
  where its shaders are kept, and translates all of its graphics shaders
  ahead of play (about 15,800 with the versions each is drawn with; it
  found 26 before), and builds a first match's graphics pipelines. The
  game also gave most of its shaders a different name from one run to
  the next, so later matches kept building hundreds of them again while
  you played: the likely cause of the short sound cuts in a match on a
  Steam Deck. They keep their names now. Homeport runs the game's shader step once more before
  your next play (about two minutes on a PC, longer on a Steam Deck).
- **Mario Golf: Super Rush: a few shaders are no longer built again in
  every session.** The game shares Mario Tennis Aces' engine and gave a
  handful of its shaders (5 of about 560 in a round) a different name each
  time it started, so those were translated again every time and their
  graphics pipelines could not be built ahead. They keep their names now,
  and the game's list of pipelines to build in the background has a first
  hole's added. Homeport runs the game's shader step once more before your
  next play (a second or two). A first round still builds its shaders
  while you play: Prepare cannot read this game's data archive yet.
- **Skyward Sword HD: the sound no longer stops for good after a
  hitch, and a first play hitches far less.** Two things came together
  on slower PCs. Prepare found none of the game's shaders (they sit in a
  folder of their own kind), so every one was built while you played: a
  first play froze for a moment again and again, most of all in the
  opening. And when the game was held up for as little as a tenth of a
  second, its music or cutscene sound went silent until the next piece
  started; in the opening that was the monster's roar, with silence to
  the end of the scene. Prepare now reads the game's shaders (2,470,
  about 20 seconds on a PC) and builds the graphics pipelines of the
  opening and the first hour ahead, and Homeport's sound output now
  waits for the game when it is late instead of running its sound dry: a
  hitch is a short gap, then the sound goes on. Homeport runs the game's
  shader step once more before your next play.
- **Super Mario Bros. Wonder: a first play no longer freezes again and
  again.** Prepare found none of the game's shaders (they are all in
  compressed files it didn't look in), so every one was built while you
  played: each new menu, course and effect froze the game for a moment,
  and the sound could skip. Prepare now reads them (about 12,800, a
  minute or two on a PC) and builds the graphics pipelines of the opening
  and the first course ahead. In our test of the first course on a
  fresh setup, 649 shaders built in play became 0 and 26 freezes became
  4 (the loading screens). The game's shader cache is about 0.9 GB.
  Homeport runs the game's shader step once more before your next play.
- **Sound: voices played at another pitch or rate are smoother, and a
  game's own sound effects that answer late no longer cut short holes.**
  Voices were resampled by taking the nearest sample (a harsh edge on
  pitched speech, as Tom Nook's voice in Animal Crossing); they are now
  played between their samples. With the 60 fps mod Animal Crossing's
  effects sometimes answered a moment late, which cut 5 ms holes into
  the sound; Homeport waits a moment for them, and plays the sound
  unprocessed when they still don't come. Checked from recordings of
  the output (no holes left in our run), not by ear.
- **Tomodachi Life: the face paint editor runs at 60 frames a second on
  a PC.** It ran at about 27: the small neural network behind the brush
  read its data from the computer's memory instead of the graphics
  card's.
- **Tomodachi Life: the face paint editor runs a little faster on a
  Steam Deck.** Its shaders took 12 ms of the GPU's time every frame,
  now about 4 ms; the editor went from 28-30 to between 30 and 38 frames
  a second in our runs (it varies from run to run). The game's shaders
  are prepared again by themselves before the next play on Linux (a
  minute or two).

## 0.4.10 (2026-12-26)

What is new:

- **amiibo: use your own amiibo dumps.** Put your `.bin` files (or Flipper
  Zero `.nfc` files) in the new `amiibo` folder next to Homeport. In a game that uses amiibo, open
  Homeport's menu (F1, or − and + together on a controller), choose
  Game > amiibo and pick one: the game sees it on the reader. Remove amiibo
  takes it off. What a game saves to an amiibo goes to a copy for that game
  only; your own file is never changed. Encrypted dumps need your own
  `key_retail.bin` next to your `prod.keys`; without it a game can still
  tell which amiibo it is, but can't read or save its data. Homeport never
  includes or downloads amiibo or keys. See docs/amiibo.md. With no amiibo
  in the folder, nothing changes.
- **Code mods that put code in the spare space at the end of the game's
  code now work.** Patches like the Animal Crossing 3.0.3 3440x1440
  ultrawide mod write new code and tables into the unused rest of the
  last memory page of a part of the game. Homeport used to leave the
  whole patch out ("it changes bytes outside the program's code and
  data"). It now applies them the way emulators do. This also covers
  patches that set starting values in the game's zero-filled memory.
  Press Prepare again on the game once after updating so the mod is
  built in.
- **60 fps mods that patch the system's frame pacing now reach 60 fps.**
  Animal Crossing 3.0.3's "60 FPS + SpeedFix" sets the interval between
  frames in the SDK's own display code (enabler_sdk.pchtxt). Homeport
  draws frames itself, so that code never ran and the game stayed at
  30 fps. Homeport now reads the patched value and paces frames to it.

What is fixed:

- **"Compile on: My PC" no longer makes a Steam Deck's build slow and
  lighter.** With a PC helping, the Deck still compiled some files itself;
  on the busy Deck those passed the 5-minute limit ("stopped after 0 s of
  compiler time, 300 s on the clock") and were built again with lighter
  optimisation, while the PC sat nearly idle waiting for them. Now a file
  that is too slow on the Deck goes to the PC and is compiled there with
  full optimisation. A PC with Homeport 0.4.10 also tells the Deck how each
  file is getting on, so the Deck waits for the PC as long as it answers,
  however many files are queued there; the time limit only counts the PC's
  own compiler time. A moment of lost Wi-Fi reconnects instead of moving
  the rest of the build to the Deck. Under the compile bar the Deck shows
  what the PC is doing ("Waiting for your PC: 9 files queued there, 5
  compiling"). A PC that compiles for a Deck also uses more of its memory
  when more is free than when its first file came. Older Decks and PCs
  still work with 0.4.10, as before.
- **Windows: when Homeport's automatic C++ Build Tools setup fails, it
  says which part failed and what to do** (download blocked, Windows'
  prompt declined, installer didn't start, another installer running, the
  Windows SDK missing from Build Tools that are already installed...),
  instead of the old "install a compiler" steps. Game stats carry that
  part as a fixed word ("setup no windows sdk"), so causes can be told
  apart. A program that couldn't be started is no longer reported as
  "declined"; a failed download says curl's reason; a fast-compiler setup
  stopped part way no longer leaves its 276 MB download behind for good,
  and putting it in place retries while a security program scans it.
- **A game whose file is gone now says so.** When a game's .nsp or .xci
  isn't there any more (an SD card or drive taken out, the file moved), Set
  it up shows "✖ Game files: … isn't there any more" with what to do,
  instead of "Checking your game files…" for ever, and its tile on the
  home screen shows "File missing". Without prod.keys the tile now says
  "Needs your keys" instead of "Almost there".
- **"Last played" counts every session.** A game played only to its title
  screen (nothing saved) still showed the last time it saved, such as "7
  days ago". Save sync still goes by the last session that saved.
- **The save picker's "Play time" line stays on its card** when the card
  has four lines (players, saved, last played, play time).
- **Full screen "Set up a game": the arrow keys, E (Next), Q and F1 work**,
  as on the other screens; before, only Tab moved on that page.
- **Mario Tennis Aces is sharp again on a Steam Deck.** The game lowers
  its picture's resolution when it thinks the graphics chip is too slow,
  and Homeport was telling it the wrong time, so on a Deck matches were
  drawn far below 720p (the match intro as low as 512 x 288) and only the
  players looked sharp. It now gets the graphics chip's real time, as
  Mario Golf already did, and stays at full resolution.

## 0.4.9 (2026-12-26)

What is new:

- **Mario Kart 8 Deluxe stutters much less the first time you race.**
  Prepare now finds the game's shaders inside its models and effects and
  makes them ready ahead of time: in a first race on Mario Kart Stadium,
  9 shaders were still made during play instead of 1,350. So far this
  covers Mario Kart Stadium and the start of Water Park; other courses
  still stutter the first time you play them. The one-time shader step
  runs again before the game's next start; nothing else is redone.
- **New: Tokyo Mirage Sessions #FE Encore.** The first 32-bit
  Switch game in Homeport. Tested at 30 fps from a new game through the
  opening and the Topic tutorial to walking around Daitama OBS, with saving
  and continuing. The story currently stops before meeting Tsubasa (she
  doesn't appear yet), so this is an early look. On a
  Steam Deck, a short check: continuing that save at 30 fps.
- **Tomodachi Life on a Steam Deck: no more blocky, pixelated paths.** On
  the Deck's AMD graphics, the island's ground drew blocks of the wrong
  ground along every path, plate and border. It now looks as it does on a
  PC. (Very thin lines can still show along some borders on the Deck.)
- **Tomodachi Life: the face paint editor opens much faster.** Opening it
  made 39 shaders on the spot (about 20 s on a PC, longer on a Deck, with
  the game frozen). Prepare now makes 28 of them ahead of time; the other
  10 are still made the first time you open it. The one-time shader step
  runs again before the game's next start; nothing else is redone.
- **Bayonetta 2 converts to a third as much code, so Prepare is much
  quicker.** The converter read many of its switch tables past their end
  and copied other functions' code into each switch, over and over: 2.7 GB
  of C, one file of 192 MB that needs 9 GB of memory to compile (on a
  Steam Deck it was built without optimisation). With exact tables for
  6,421 of its switches it is 886 MB; on our PC the compile took 19
  minutes instead of about two hours, and the game's program is 267 MB
  instead of 864 MB, every file fully optimised. Prepare it again to get
  this. *Tested on PC with the new conversion:* the title, menus,
  continuing from a save, the jet fight and about 20 minutes of the
  Belief boss fight on the bridge across its checkpoints, no crash or
  stall (not yet beaten by our test script). *Steam Deck, with this
  build:* 60 fps in the title, menus, the jet fight (first play, short
  dips while shaders are made) and the Belief fight. The 32–39 fps noted
  in 0.4.1 were measured while the Deck was busy with other work.
  *Not tested:* the end of the Belief fight, Chapter I onward.
- **Tomodachi Life on a Steam Deck: the face paint editor opens in about
  4 seconds instead of 45.** On the Deck, results the editor's GPU
  programs wrote never reached the game, so it kept retrying, about 2,000
  times. They now arrive, and Prepare also builds the editor's 39 GPU
  programs with the graphics driver ahead of time. While you paint, the
  editor now runs at about 30 fps on the Deck (it waits for those results
  every frame).
- Game stats: a Prepare that fails after the version check (for example
  damaged game files found while extracting) now reports the game version
  that passed the check, instead of "other".
- **A failure inside Homeport no longer closes the game without a word.**
  When Homeport's own code fails while the game runs (on any of its
  threads), the game stops with a plain message in the error window, and
  last_run.log gets the details (which thread, where, and a backtrace) to
  send us. Before, the window just vanished, or the game froze with its
  sound playing. Running out of graphics memory says so, with what to do.
- **Shared shader lists are checked more closely and kept apart.** Entries
  from the shared lists (Settings, on by default) must fit together and
  match the game's shaders before they are built. They are kept in a list
  of their own, used only while sharing is on, so your own list is never
  changed by them. If a game ever closes while building one, that entry is
  dropped at the next start and never taken again, during play as during
  Prepare.
- **The update address is no longer saved in your settings** unless you
  changed it. Homeport reads it from the program each time, and old
  settings that only held the built-in address are cleaned up.
- **Logs start with a short system summary.** `prepare.log` and
  `last_run.log` now begin with the system and its version, the processor
  and its cores, memory (total and free), every graphics card with its
  driver version (and which one games use), the games drive (SSD, hard
  disk, SD card or network drive) and its free space, the display's
  refresh rate, Homeport's version and the C compiler. Paths show your
  home folder as `~`; no names are in it.
- **The log before is kept.** Starting a new Prepare or game keeps the
  previous log as `prepare.1.log` / `last_run.1.log` (and the one before
  that as `.2.log`), so pressing Prepare again no longer overwrites the log
  of the try that failed. Report a problem puts them in its zip.
- **When the Build Tools install fails**, `prepare.log` now says the
  installer's own exit code and the last lines of its own log, and game
  stats send that exit code instead of a plain "exit 1".
- **A game that stops showing pictures for 30 seconds** writes what each
  of its threads is doing into `last_run.log`, once, and goes on (it may
  just be loading). It says so too when the picture moves again.
- **The same Prepare failure twice with the same files** replaces the
  Prepare game button with the steps that fix it, since pressing it again
  would give the same answer. "I've done these steps" brings the button
  back, and so does choosing other files.
- **Support code.** Every error window shows a random six-character code;
  it is in Copy details and at the top of a log you send. Saying it in
  #help lets us find your log. It is new for every report and says nothing
  about you or your computer.
- Groove Coaster: Future Performers is marked as working on a Steam Deck
  (confirmed by a player).

## 0.4.8 (2026-12-26)

A faster compiler, set up by itself, and a setup check before Prepare.

- **Homeport sets up its own fast compiler on Windows.** Prepare now gets
  LLVM's clang (version 23.1.6, from LLVM's official release, checked
  against its SHA-256) by itself: a 280 MB download, about 200 MB on disk
  in `%LOCALAPPDATA%\Homeport\tools`, no extra Windows prompt and nothing
  installed on the system. It builds games several times faster than
  Microsoft's compiler, with less memory. Nobody has to install LLVM by
  hand anymore. If it can't be set up (no internet), Prepare builds with
  Microsoft's compiler as before and tries again next time. Games you
  already prepared keep playing as they are; the next Prepare uses it.
  Animal Crossing 3.0.3 builds in 54 minutes on a 16 GB PC (2 h 46 min
  with Microsoft's compiler).
- Building with clang on Windows: a file that runs out of memory beside
  the others is built again when there is room, as with Microsoft's
  compiler, instead of failing the build; the heaviest generated files
  start with lighter optimisation, so they no longer hold up the build
  for many minutes each. A system LLVM older than version 22 is passed
  over, and a change to `PATH` no longer rebuilds a whole game.
- 0.4.8 is an optional update: 0.4.7 keeps working.
- **Clearer messages when the Build Tools install fails.** A Visual Studio
  Installer that is still running (an earlier Prepare's) is waited for
  instead of failing at once. Windows without winget, or winget failing,
  uses Microsoft's own installer (checked for Microsoft's signature). A
  closed installer window or a "No", another install in progress, no
  internet, a full drive and a needed restart each get their own message,
  with what to do.
- **Homeport checks your setup before Prepare, not during it.** As soon as
  you pick a game, a short checklist shows whether everything is in place:
  your keys (and whether they are new enough for the game and the
  firmware), the console fonts, the game file and its update (the right
  game, the base game and not an update or DLC, an update version Homeport
  supports, nothing of another game), the games folder (can be written, not
  a FAT32 drive for files over 4 GB), the room on its drive and the C
  compiler. Each line is a tick or says exactly what to get, for example
  "Dump update 1.1.1 from your Switch". Prepare stays off until nothing
  blocks, so a missing update no longer shows up as a failed Prepare after
  minutes. Library tiles say it too ("Needs its update", "Wrong file
  picked", "Ready to prepare"). A new button checks your files byte by
  byte, to find a damaged copy before preparing.
- Game stats: a Prepare stopped by the player's setup (a missing or other
  update, a wrong file, a game not supported yet) is counted on its own,
  not as a failed Prepare. The checklist sends nothing else, except, for
  players who said yes to game stats, the title ID and version of a game
  Homeport doesn't support yet (as a refused Prepare did), so we can see
  which games people want.
- Game stats: a play report is no longer held back by the day's limit of
  six Prepare reports. A player whose Prepare failed a few times before the
  game worked had their first session wait for the next day, and it never
  arrived if they didn't start Homeport or a game again within a week.
- **"Update later" on the Update required screen.** Update now stays the
  main choice; Update later (B on a controller or Steam Deck) first warns
  that an out-of-date Homeport may not run games well and that we can only
  help with problems on the latest version, then everything works as
  before, with an "Update available (recommended)" banner and its Update
  button. Homeport asks again the next time it starts. A required update
  found while Homeport is open (or while a Prepare or a game runs) never
  takes over the screen any more: only the banner, until the next start.
  Games started from Steam or a desktop shortcut never wait for the update
  screen. Game stats already say which Homeport version played.

## 0.4.7 (25 December 2026)

Building games on PCs with 16 GB of memory.

What is fixed:

- **Preparing a big game no longer fills a 16 GB PC's memory on Windows.**
  With Microsoft's C compiler (what Homeport installs when no other is
  there), the Build step started one compiler per processor core with no
  look at memory: Animal Crossing went to 99% memory and the PC crawled
  for over an hour. Now each file is compiled on its own, only while
  there is memory for it, and all compilers together stay below what was
  free when the step began. A file that needs more is built again on its
  own after the others, then with lighter optimisation if it still
  doesn't fit, instead of the PC swapping. The Build step says when it
  builds fewer files at once to fit in memory, and warns when memory is
  almost full.
- **Animal Crossing 3.0.3's two giant code files (372 and 268 MB) are
  written as many small ones**, which compile side by side in far less
  memory. Only files over 128 MB are cut, between functions; other games'
  code doesn't change. With Microsoft's compiler those pieces get lighter
  optimisation (minutes instead of hours; the game still runs at 30 fps).
- **The Build step no longer says "almost done" at 47%.** It counts
  files with every compiler now, and says "almost done" only near the end.
- **A build that runs out of memory says so**, with what to do, instead of
  "could not finish building the game".
- **A C compiler that can't start is no longer blamed on a failing drive**
  (seen on a SteamOS handheld): the error says the compiler couldn't
  start, and how to repair its setup.

## 0.4.6 (25 December 2026)

Errors that say why and how to fix it, a quick Prepare again after
changing mods, Echoes of Wisdom at a steady frame rate, and older Linux
and Steam Deck builds checked for code the compiler may have got wrong.

What is new:

- **Error messages say why, with the numbers, and how to fix it on your
  system.** Each one now says what happened, the specific cause (the
  update you have and the one needed, how much memory the computer has and
  how much the step used, how much space is needed and free, which file,
  where a dump's checksums first differ, which key generation is missing),
  and numbered steps for Windows, Linux or the Steam Deck (a page file,
  swap, freeing space, the compiler, drivers). Where Homeport doesn't know
  why, it says so instead of guessing, and asks for the log. **Copy
  details** (was Copy error) copies all of it; **Open the guide** opens the
  matching section of the troubleshooting guide; every message says when
  to ask in #help. Being out of memory on Linux is no longer "something
  unexpected", a damaged or mismatched update no longer reads as "a version
  Homeport doesn't support", and an unsupported version says that
  preparing again with the same files gives the same answer.
- **If Homeport closes in the middle of a Prepare, it tells you next time.**
  The next start says which game and step it was at, and what it found
  out: its window ran out of memory, Windows or Linux reported memory
  running out (with the programs that used the most), the computer
  restarted, or that it doesn't know; with what to do.
- **The console fonts step finds more firmware and says what went wrong.**
  Firmware that is newer than your keys was reported as "no fonts in the
  firmware" (and the advice was to install the firmware again); now Homeport
  says the keys are too old. Firmware kept as a console's NAND keeps it (in
  "000000XX" folders), or a firmware folder chosen a level or two too high, is
  found. Firmware files Homeport isn't allowed to read, a firmware .zip that
  wasn't unzipped and a keys file that can't be read each get their own
  message. A Prepare stopped during the fonts step no longer leaves cut-off
  fonts behind, and fonts that came read-only from a chosen folder no longer
  stop the next Prepare.
- **Echoes of Wisdom keeps one frame rate for the whole session.** On a
  Switch the game switches between 60 and 30 fps by itself; in Homeport
  that flipped back and forth as you played, which looked like stutter. It now
  plays at a steady 30 fps. While you play, Homeport measures whether this
  computer could hold 60, and after about 15 minutes of play asks you once
  (as for Kirby). 60 fps is also in Advanced on the game's page
  (experimental: a slow stretch stutters instead of dropping to 30). On a
  Steam Deck it stays at 30: its frames are too slow for the offer.
- **Preparing again after adding or removing a code patch is quick.**
  Homeport now keeps each game's compiled code after Prepare (about as
  large as the game's program; 0.4.4 removed it) and, the next time, only
  compiles again the few files whose code changed: minutes instead of
  hours. Turning a patch off again brings back the code from before
  without compiling. A Prepare that was stopped carries on from the files
  it had finished. After an update or a new compiler everything is
  compiled, as before. The mods page says when Prepare again will be
  quick. `swrc remove-build-files --all` gives the space back.
- **Game stats (for those who said yes) arrive sooner.** A game started
  from a Steam or desktop shortcut sends what was waiting before it starts,
  so players who never open Homeport's window are counted too, and on
  Windows a session Homeport didn't see end is no longer kept back for a
  week (and then deleted) when another program got its process number.
- Game stats say why something failed: the step it really happened in
  (a game or update Homeport doesn't prepare is now "version check", with
  the version found), an exact reason (out of memory, missing or wrong
  update, damaged dump, unreadable file, no write access, Homeport or the
  compiler crashed, stopped from outside, cancelled...) and, for players who
  agree again (consent 3), what helps find out why: the exit code, the
  compiler and its version, free memory and drive space, the failing file's
  number, the system's version and a crash's trace in the game's code.
- Game stats count every session, however short, as "under 1 min" or
  "1–2 min" (0.4.5 said "under 2 min"), say when a game stopped before its
  first picture, and mark a short session that crashed or was stopped from
  outside. (Needs the game stats server of 0.4.6: an older one refuses
  "1–2 min".)
- **Send the log**: when something fails, players with game stats on can
  send the end of the log privately to the Homeport team after reading it;
  names, folders, computer names and addresses are taken out first.
- **Linux and Steam Deck: games prepared before 0.4.4 are checked for code
  the compiler may have got wrong.** When the compiler crashed on part of a
  game, older Homeport built that part again in a way that the compiler on
  many Linux systems and the Steam Deck (clang 18) can get wrong, so the
  game could crash at start or misbehave (Mystery Dungeon DX, Smash, Mario
  Golf). Homeport now finds such parts from the game's Prepare log and
  offers "Rebuild N files": only those are built again (without
  optimisation, which the compiler always gets right) and the game is
  linked again. It takes minutes, the game stays playable as it was until
  the new one is ready, and saves aren't touched. A game whose build files
  were tidied away after Prepare needs preparing again; Homeport says so.
  Developers: `swrc old-code --game <folder> [--fix]`, and `swrc build
  --at-o0 <files>`.
- Linux and Mac: a game's code is linked under a temporary name and only
  then put in place, so a link that fails leaves the game as it was.

## 0.4.5 (25 December 2026)

Hotfixes for crashes while preparing games, and updates are now required.

- **Updates are now required.** When a new Homeport is out, an older one
  shows "Update required" (Update now, Quit) before it prepares or plays,
  also for games started from Steam or a shortcut; a game being played is
  never stopped. Offline, Homeport plays as before, and if an update fails
  it says why and lets you play anyway that time. Your games and saves
  stay as they are.
- **Smash's recompile step needs much less memory.** On a computer with
  16 GB it could run out of memory and stop after a few minutes (on Linux
  the system closed it). Press Prepare game again after updating.
- **When Linux closes a step because memory ran out,** Homeport now says
  that it ran out of memory instead of "Homeport could not finish this
  step".
- **A game file that doesn't match its update** (a player's Bayonetta 3
  with 1.2.0): Prepare now stops at once and says which file is damaged,
  the game or the update, so you know which to dump again. An update file
  that holds more than one program always patches the game's own one.
- **Game stats (for those who said yes):** short sessions are counted too
  (until now only two minutes or more, or a crash), shown as "under 2
  minutes": a game that stops soon after it starts is what we most need to
  hear about. A session of two minutes or a little more no longer counts as
  0 minutes, and the report after a game
  goes out first, before the shared shader list, so that it is sent even
  when Homeport closes straight after the game (a Steam shortcut, or
  Steam's Exit game).

## 0.4.4 (25 December 2026)

**For this update: have about 500 MB free, and don't switch the computer
off during it.** It's still done by the updater you have now; from this
version on, a full drive or a power cut in the middle does no harm.

Safer saves, linking and online play. After updating:

- **Update Homeport on all your computers.** Homeport 0.4.3 and older don't
  note enough about a save for a newer one to be sure. Until all have
  0.4.4, close a game on one computer before you play it on another: if it
  was open on both, the one closed last can still replace the other's
  progress. You may also see a save twice where one would do. If progress
  is missing, look under Restore a backup on the computer you played it on.
- **Link your computers again** once all of them have 0.4.4 (both need it
  for that). The old link goes on working meanwhile; the new one is safer.
- **Online play with friends:** if someone hosts for the first time with
  0.4.4, everyone who joins needs 0.4.4 too. If you hosted before, your
  friends can go on as they are; ask them to update, then send them the new
  invite (see Hosting online play below).

What is new:

- **A save played on two computers is kept twice in more cases.** Before,
  the game you closed last could replace the other computer's progress:
  for example a game left open on the PC while you played on the Deck, a
  clock that was wrong, a battery that ran out before the session was
  noted, or a game folder you copied to the other computer by hand.
- **Restore a backup.** Saves… now lists the copies Homeport makes before
  each session, before sync or an import replaces a save, and when you
  remove one. With a controller: More on a save, then Restore a backup….
  A backup comes back as a new save beside the others, so nothing you
  have now is replaced.
- **A game can't be started twice at once,** also when an older version
  plays it, or Homeport was closed or crashed meanwhile. Saves aren't
  synced, imported or sent while the game runs.
- **Opening a game and closing it at the title** no longer counts as
  playing: "Last played" stays as it was, and that save doesn't replace a
  newer one from another computer.
- **Import save** goes to the profile that plays the save, not always to
  the first one, and copies the whole save to your backups first.
- **Lists and settings are safer.** When another program has the list of
  saves, your profiles, the links with other computers or Homeport's
  settings open, or the drive is full, Homeport leaves the file as it is
  instead of starting a new one.
- **Add to Steam** leaves another program's shortcut of the same name
  alone, and keeps what you set on Homeport's own (hidden, collections,
  launch options).
- **A portable copy's `--add-to-steam` is hard to get wrong.** It asks for
  your SteamGridDB key the first time (paste it, or press Enter to skip),
  checks it and keeps it in the copy; `--add-to-steam --key YOUR_KEY` works
  too. A broken settings file or a key under the wrong name is pointed out
  with what to fix, and at the end it says what it added, where the
  pictures came from, and that Steam must be restarted. Make a portable
  copy… can bring your key along (off unless you tick it).
- **Preparing and updating say more, and stop when asked.** A Prepare can
  be cancelled, with a controller too, and its compilers stop at once. A
  full drive, a damaged dump or a version Homeport can't prepare is named
  before the long part begins. Updating says how it went, in Game Mode
  too.
- **Updating Homeport is safer.** A download that fails or is closed half
  way leaves nothing on the drive, a power cut during the swap doesn't
  break Homeport, and messages say what happened and what to do. Your own
  files in Homeport's folder are never touched, also ones ending in .old.
- **A new Homeport is offered where you are.** Homeport looks again every
  6 hours while it's open (never while a game plays). In full screen a
  card offers Update now or Later; in the window the banner does. Later
  waits until Homeport starts again. Once the update is in, Restart
  Homeport now opens the new one.
- **Updating is safer on Windows.** A download stops when Homeport closes,
  a virus scanner looking at a new file is waited for, there is always a
  Homeport to start during the swap, and a folder Homeport may not change
  is said so.
- **Finding your games:** Find automatically lists every dump, Browse…
  finds the game's updates and DLC, and two dumps with the same file name
  get a folder each.
- **Delete build** also removes a collection's other games and the DLC it
  made; your saves and settings stay.
- **Tomodachi Life: Living the Dream** (1.0.4 update needed) starts and
  plays. *Tested on PC:* a new game with name entry, the first Mii and its
  house, the food shop, feeding, a gift and the first level up, the
  Wishing Fountain and the first Mii News, the face editor, a second Mii,
  saving and continuing after a restart; about 30 fps, with sound. Prepare
  translates its shaders ahead, so a first play doesn't wait for them.
  *Not tested:* relationships between Miis, the later shops, drawing your own items,
  touch, local play, more than the start of a new game on the Steam Deck.
- **Pokémon FireRed and LeafGreen** (the Nintendo Switch releases, every
  version and language, no update) can be prepared. *Tested on PC with
  English FireRed:* the title, a new game through Professor Oak's
  introduction, Pallet Town, Oak's lab, the first battle, saving in the
  game and continuing, 60 fps with sound; English LeafGreen and both
  games in French, German, Italian, Japanese and Spanish: a new game to
  Pallet Town and saving. *Steam Deck:* English FireRed at 60 fps in
  handheld mode. *Not tested:* the rest of the game.
- **Pokémon: Let's Go, Pikachu! and Let's Go, Eevee!** (1.0.2 update
  needed for each) start and play at 30 fps with music. *Tested on PC
  (Pikachu):* the intro, a new game, the house, Pallet Town, Professor Oak
  on Route 1, catching the partner, Oak's lab and the Pokédex, catching
  wild Pokémon on Route 1, saving and continuing. *Eevee:* the intro, a
  new game and saving. *Steam Deck:* both at 30 fps (short checks). They
  only take the console's own controls; Homeport keeps those connected
  when docked, so a normal controller works, and throwing a Poké Ball is
  the A button (aiming by motion isn't supported). *Not tested:* battles
  with trainers, the rest of the game.
- **Pokémon Mystery Dungeon: Rescue Team DX** (1.0.2 update needed)
  starts and plays at 30 fps. *Tested on PC:* the opening, the personality
  quiz, choosing a partner, naming and the first floor of Tiny Woods, and
  continuing from the game's own dungeon save. *Steam Deck:* 30 fps to the
  first floor of Tiny Woods. *Not tested:* the rescue base. (Fixed on the
  way: dungeon floors drawn with black holes, now and then a huge green
  triangle; a crash at boot on Linux.)
- **Pokémon Brilliant Diamond** (1.3.0 update needed) starts and plays at
  30 fps, with Shining Pearl's fixes and colours. *Tested on PC:* the
  language pick, the intro, a new game, the bedroom, saving, Twinleaf Town
  and meeting Barry, and continuing after a restart. *Steam Deck:* mostly
  30 fps continuing in Twinleaf Town (a short check). *Not tested:* the
  rest of the game.
- **Bayonetta 3** (1.2.0 update needed) starts and plays. *Tested on PC:*
  the title and menus, a new game, the whole Prologue with its fights and
  both bosses to the results screen, Chapter Select, the items and archives
  screens, the first fight of Chapter 1 and exploring on to the Passage of
  Mysteries and through the seal behind its waterfall (60 fps while
  exploring), dying and retrying, continuing after a restart, a session of over 11,000 frames in Chapter 1 (the
  picture stayed right); 55-60 fps in the Prologue's fights when the PC
  isn't busy, 50-60 in Chapter 1's first area, cutscenes 30; music,
  effects and voices play. Hedges, trees and clouds are cut out as on the
  Switch, without magenta patches. *Tested on Steam Deck:* 42-52 fps in the
  Prologue's first fight, 56-60 in Chapter 1's first fight and while
  exploring, saving and continuing; preparing it there took about an hour.
  *Not tested:* Chapter 1 from its second Verse on and the rest of the
  game, playing as Viola, the side chapters, a save point later in
  Chapter 1. On the Steam Deck it uses up to 5.8 GB of graphics memory, close to the
  limit: long Deck sessions are untested.
- **Kirby and the Forgotten Land** can run at 60 fps (experimental, off by
  default; Advanced on the game's page). On a PC it plays at normal speed
  in the first stages we tested; on a Steam Deck it reaches 60 in lighter
  areas and drops to the 40s in busy ones, so 30 is smoother there. *Not
  tested:* timed missions, later bosses, two players at 60.
  While you play at 30, Homeport measures whether 60 would hold on your
  computer (15 minutes of real play, busy places included). If it would, it
  asks you once, after the game has closed: Yes switches to 60 from the next
  start; Not now asks again only after a Homeport update or on new hardware.
  It never switches by itself during play.
- **Fewer freezes the first time you play** (the one-time shader step runs
  again before the next start of these games; nothing else is redone):
  - *Super Mario 3D World + Bowser's Fury:* Prepare now finds every shader
    a new game's first minutes draw with. It missed 84 of 407 (Animal
    Crossing-style shaders kept in archives inside archives, and the
    shaders sead draws simple shapes with). Graphics pipelines built ahead:
    951 of 957 (was 862). A new player's first run on a PC: no shader made
    while playing (was 105), frames over 45 ms 10.8 s → 5.8 s in all, the
    worst 2.9 s → 0.9 s (what's left is loading textures).
  - *Animal Crossing: New Horizons:* the 62 shaders Prepare missed (in
    archives it didn't read, and changed a little once loaded) are found.
    A cold run on a Steam Deck: 25 shaders made while playing → 1, frames
    over 45 ms 30.8 s → 18.9 s, the worst 7.8 s → 1.2 s.
  - *Pokémon Shield and Sword:* Prepare reads their .gfpak packs. A cold
    run on a PC: 364 shaders made while playing → 18, frames over 45 ms
    15.5 s → 4.9 s; on a Steam Deck 77.5 s → 56.2 s. Sword uses Shield's
    list (not checked on Sword).
  - *Zelda: Breath of the Wild:* 530 of the 534 shaders a cold run uses are
    found (was 449).
- **Linux builds:** after a compiler crash, Prepare now builds that file
  again without optimisation. Before, the compiler was retried with one
  of its steps switched off, which could keep wrongly compiled code
  (Mystery Dungeon DX crashed at boot on the Steam Deck).
- **Prepare no longer fails with 'TIME_UTC undeclared'** on Linux PCs that
  build with gcc.
- **Saves:** renaming or deleting save files right after saving no longer
  fails on Windows; maths settings are set correctly for every game thread.
- **Games no longer rewrite their shader cache file over and over while
  starting;** repeated lines in the shader list are cleaned up once. Less
  writing to the SD card on the Steam Deck.
- **Graphics fixes:** missing shaders are retried when their translator
  restarts; a lost graphics card ends the game cleanly after trying to
  save; Breath of the Wild no longer drops long-unused command lists in
  long sessions; fixes for moving shapes on the Steam Deck, depth copies
  and window resizes.
- **Steam Deck: a game that needs too much graphics memory no longer
  freezes the whole Deck.** SteamOS lets all programs together have half of
  the RAM (8 GB) for graphics; past that its graphics driver could lock up,
  picture and buttons included, until a restart. Homeport now stays below:
  textures not used for a while make room first, and as a last resort the
  game closes with a message.
- **Long sessions no longer fill the graphics memory.** Textures of areas
  left long ago were kept until the game was closed; when the memory ran
  out, games slowed down and pictures could turn black. They now make room
  when it gets tight, on every system.
- **Shining Pearl draws much more efficiently:** on a Steam Deck it now uses
  about 1.6 GB of graphics memory instead of 4.2 GB.
- **Shining Pearl:** colours checked against the console; they match, and
  mornings are paler there too.
- **Linking two computers is safer.** The code now has 8 numbers, and both
  computers need 0.4.4 or newer to link; with an older one Homeport says to
  update both. Computers that are linked already stay linked and go on
  syncing, also with an older Homeport on one of them. Homeport shows
  **Link again for a safer connection** beside such a link: once both are
  updated, link them again with a new code. It takes a minute, and your
  saves stay as they are.
- **Unlink** now takes effect at once, also while the other computer is
  syncing or having something compiled.
- **Compiling for a linked Steam Deck** has a switch of its own on the PC:
  Link another computer > Let linked computers compile on this PC. It
  starts on if you had linked computers before, else off. The PC also
  refuses code that could make its compiler read files on the PC; the Deck
  then compiles that file itself.
- **Hosting online play:** the invite now has a key in it, and the server
  signs in only players who have it. It also knows each player again, so
  nobody can play as someone else, and has limits on what it takes and
  keeps. Hosting with a VPN's address, it listens on the VPN only. *If you
  hosted before:* your friends can go on playing with what they have. Send
  them the new invite once they've updated, then switch off Who can join >
  Let in friends who joined before Homeport 0.4.4.
- **Two players online with the same number:** people without a profile, or
  with one from before Homeport had profiles, share a number and count as
  one player. The second can't sign in (before, they threw the first out).
  A new profile on one side solves it.
- **Mods:** the page says plainly that a code patch can do anything a
  program can, so only use ones you trust.
- **Game stats** (for players who said yes) are more useful: a session
  still counts when Homeport was stopped with the game (Steam's Exit game,
  the power going), sent the next time Homeport starts; the lowest frame
  rate leaves freezes out (they are counted on their own); more processors
  and graphics cards are named (Ryzen AI Max and Ryzen 200, built-in and
  laptop Radeons, the plain RX 6700 and 7700, Arc on Linux), and a
  Prepare that fails at the console fonts or the disk space check says
  why (no firmware, keys older than the firmware, no fonts in it, the copy
  failed; a drive too small, with the GB needed and free, rounded, or a
  game file that isn't there). A game Homeport doesn't support yet (or an
  update it doesn't support) is sent as its title ID and version number,
  instead of only "other", so we can see which games people want. The
  sizes and the title ID are new in a report, so players who said yes are
  asked once more.
- **A game Homeport can't prepare yet** now points to our Discord: ask for
  it in #game-requests (or give it a thumbs-up there), and #supported-games
  lists every game and the update each one needs. The message has an
  Open Discord button.

## 0.4.3 (24 December 2026)

- **Shining Pearl and Brilliant Diamond: fixed a freeze on the Steam Deck
  when loading into the world** (graphics memory doubled while the game
  moved the same memory back and forth).
- **"Help make Homeport better?"** Homeport asks once whether it may send
  game stats: how smoothly a game ran, whether it or Prepare crashed, and
  the kind of computer you have. They're used only to improve performance
  and fix crashes. No names, no files, no saves, nothing you type. Nothing
  is sent unless you say yes, and you can turn it off at any time.
  docs/privacy-stats.md lists everything that is sent.
- No game needs to be prepared again.

## 0.4.2 (23 December 2026)

- **Fixed: missing sound in Animal Crossing with the 3.0.3 update.**
  Villagers' speaking voices (tested with Tom Nook) and some background
  sounds were missing; they're back. Other games with the newest sound
  system could be affected the same way. *Not tested:* indoors, by the
  sea, other villagers.
- Only the program that plays games changed: no game needs to be
  prepared again.

## 0.4.1 (23 December 2026)

Five Unity games, Bayonetta 2, Mario & Luigi: Brothership, Super Mario
Bros. Wonder and Mario Strikers: Battle League. Unity's garbage collector
pauses the game's other threads while it looks through their memory;
Homeport now does that (`svcSetThreadActivity` and
`svcGetThreadContext3`), which every Unity game needs to get past its
first seconds. Their code (IL2CPP) also needed new recompile settings, so
each converts in minutes instead of filling the disk. Bayonetta 2, Mario &
Luigi: Brothership, Super Mario Bros. Wonder and Mario Strikers (not Unity
games) are listed after them. Every game below was tested only as far as
it says; "Not tested" means just that.

- **Sports Story** (1.0.5 update needed) starts and plays. *Tested on PC:*
  the title, the opening, the intro through to walking on the beach and
  into the town, saving and loading that save after a restart; mostly
  55–60 fps. *Steam Deck:* plays, mostly 30–35 fps in the town and on
  the beach, with music. *Not tested:* the sports themselves, the rest of
  the game.
- **Final Fantasy XV Pocket Edition HD** (1.1.0 update needed) starts and
  plays. *Tested on PC:* the title, a new game's opening, pushing the car
  and walking around Hammerhead, docked and handheld controls, continuing
  from a save made there; 60 fps when the PC isn't busy. *Steam Deck:*
  plays at about 32 fps in Hammerhead, with sound. *Not tested:* the
  story after Hammerhead, fights. (Fixed on the way: red and orange
  speckles along edges, on the Deck and on a PC at 16x anisotropic
  filtering.)
- **Pokémon Shining Pearl** (1.3.0 update needed; 1.1.1 also works)
  starts and plays at 30 fps (short dips when a map loads). *Tested on
  PC:* the language pick, the title, the intro, the bedroom and Twinleaf
  Town, Barry's house, Route 201 and Lake Verity, choosing a starter and
  the first battle, autosaves and continuing from them; music plays. With
  1.3.0, a 1.1.1 save continues in the bedroom and Twinleaf Town at
  30 fps. *Steam Deck:* starts in about 16–22 seconds from an SD card;
  plays, mostly 26–30 fps in Twinleaf Town, with
  music (guest memory is imported there for this game, or the player
  wasn't drawn). *Known issue:* colours look paler than on the console
  (being worked on). *Not tested:* the rest of the game. Brilliant Diamond
  isn't in the supported list yet. (Fixed on the way: Homeport's forced
  anisotropic filtering is used only on textures with mipmaps in this
  game; on a colour-grading lookup strip it gave green and cyan speckles
  at bright edges.)
- **Groove Coaster Future Performers** (1.0.15 update needed) starts and
  plays. *Tested on PC:* the title (hold a button down a moment), the
  menus, Performance mode, song select, a whole song on Easy with its
  results, the score kept afterwards; sound in time; 60 fps with short
  dips in songs. *Steam Deck:* starts and shows the title and attract
  movies at about 38 fps with sound; scripted presses didn't get past the
  title there, so songs on the Deck are untested. *Known issue:* one
  dialog's text runs over itself. *Not tested:* Story mode, harder
  difficulties, long sessions.
- **Super Mario RPG** (1.0.1 update needed) starts and plays. *Tested on
  PC:* the title, the opening movie, a new game through Bowser's Keep with
  its battles and the Bowser fight, Mario's house and Mario's Pad,
  autosaves and continuing from them; 55–60 fps in fields and battles,
  story scenes 35–45; music plays. *Not tested:* Mushroom Way onwards, the
  rest of the game, Steam Deck.
- **Bayonetta 2** (1.2 update needed) starts and plays. *Tested on PC:*
  the opening movies, the title and menus, a new game through the
  Prologue's narration, cutscenes and combat lessons, the fight on the
  fighter jets, jumping from jet to jet onto the train and the Belief boss
  fight on the bridge; continuing from an autosave and after a death;
  60 fps in menus and fights, cutscenes 30 (as made); music, effects and
  voices play. Its code is now converted with corrected tables for 14 of
  its switches (some copies of them had missing targets); re-tested on PC
  after that, except the end of the Belief fight. *Steam Deck, with the
  earlier settings (not re-tested with the new ones):* 32–39 fps in the
  jet fight, Witch Time, saving and continuing (preparing it on the Deck
  takes about four hours); the title screen and menus run at about 38 fps
  instead of 60, their music plays cleanly. *Not tested:* the end of the
  Belief fight with the new settings, Chapter I onward, Tag Climax. (Like Bayonetta, its shaders can't be prepared ahead, so its draws now wait
  for them the first time instead of being left out: with an empty cache
  about 3700 draws were missing, most in Verse 1's first frames.)
- **Mario & Luigi: Brothership** (no update needed, 1.0.0) starts and
  plays at 30 fps (as made) with sound. *Tested on PC:* the opening
  movie, a new game on the first island (walking, jumping, climbing), the
  first battle, the autosave and Resume from the title's Load screen. Its
  start shows the loading picture for about two minutes. *Not tested:*
  Shipshape Island and the rest of the game, Steam Deck.
- **Super Mario Bros. Wonder** (with its 1.2.1 update) plays at 60 fps with
  sound. *Tested on PC:* the title, the user and character choice, the
  opening in the Flower Kingdom, the first world map, the first course with
  its checkpoint and Wonder Flower, losing lives and a game over, and
  saving and continuing from the title. *Not tested:* the rest of the game,
  more than one player, Steam Deck.
- **Mario Strikers: Battle League** (1.3.2 update needed) starts. Its larger
  memory reservation and the NVN version it checks for are handled. Tested on
  Windows: the opening, the first lesson, the main menu and a full Quick Battle
  match against the computer, and quitting a lesson or a match back to the
  menus (its loading screen waits for 7 movie pictures; we offered 4, and
  it hung). Its code is now converted with the right table for one switch
  (three of its four cases were missing); re-tested on PC after that.
  Matches run at 60 fps on the PC. *Steam Deck, with the earlier settings
  (not re-tested with the new ones):* matches mostly at 55 to 60
  (handheld), with dips in goal scenes. Local play only. *Not tested:* the
  other modes, more than one player.
- **Fixed: Bayonetta no longer stops at the first attack with another
  weapon.** Prepare it again to get the fix. Not every weapon combination
  is tested.
- *Known issue:* Animal Crossing: New Horizons 3.0.3 is missing some
  sounds: villagers' speaking voices and some background sounds (fixed
  in 0.4.2).
- **Faster drawing** in games that let the GPU write many buffers: the
  list of those writes was gone through in full for every new one once it
  held 4096 (Mario Strikers' matches went from 10 to 60 fps).
- **Closing Homeport no longer ends a running game.** The game goes on
  playing; its play time is still recorded and its saves still synced
  when it ends. Until then Homeport won't start it a second time, move it
  or change its files, and a Homeport opened again shows it as playing.
- **Closing a game from Steam keeps its save.** Steam's **Exit game**
  (and Ctrl+C or closing the console window) now asks the game to close
  the way closing its window does, so saves written while closing are
  kept (Kingdom Hearts Re:Chain of Memories lost its save this way). A
  game that doesn't close within 20 seconds is ended. Started from Steam
  through Homeport, the request is passed on to the game. *Tested:* on
  Windows (Ctrl+Break and closing the window: Re:CoM's save kept) and on a
  Steam Deck from a terminal (Legends Z-A closed in under a second).
- **Fixed:** Homeport's freeze check could crash it after a long pause
  (a stack dump read the state of threads that had ended).
- **Kingdom Hearts: Start with…** (in the game's menu, or Advanced on its
  page) makes Play start Kingdom Hearts Final Mix, Re:Chain of Memories,
  II Final Mix or Birth by Sleep directly instead of the collection's
  menu; the menu stays the default.
- **Fewer stalls the first time you play** Kirby and the Forgotten Land,
  Echoes of Wisdom, Pokémon Legends: Arceus, Animal Crossing, Super Mario
  3D World and Super Mario Odyssey. Prepare now finds many more of their
  shaders (Kirby's and Echoes of Wisdom's all of them, where it found none
  before), makes the extra versions of them the game's drawing needs, and
  has your graphics driver build their pipelines there and then ("Building
  the graphics pipelines": half a minute to a few minutes). *Measured on
  PC* with nothing built yet, the time the game spent frozen (frames over
  45 ms) in the first 1-2 minutes: Animal Crossing 38 s → 6.5 s, Echoes of
  Wisdom 27.5 s → 3.8 s, Odyssey 14.4 s → 3.6 s, Arceus 6.0 s → 2.4 s,
  3D World 5.8 s → 3.5 s. *Steam Deck:* Kirby 7.3 s → 2.4-4.3 s, Echoes of
  Wisdom 7.6 s → 6.0 s, Arceus 7.7 s → 4.1 s; Animal Crossing not better
  yet (about 60 of the shaders it draws with still aren't found, and the
  Deck translates each slowly). A game you already prepared gets this by
  itself: the next time you press Play (or start it from Steam), Homeport
  shows "Getting the graphics ready for a smooth first play (once)" for a
  minute or two first (from Steam in a small window, with **Skip for
  now**). No new Prepare. *Not done yet:* Pokémon
  Sword/Shield, Scarlet/Violet, Zelda: Breath of the Wild, Smash and the
  other games (their shaders are stored in ways Prepare can't read yet).
  *Steam Deck safety:* one file in 3D World holds a program whose header
  contradicts itself; Prepare translated it as a vertex shader under a
  pixel shader's name, and building it crashed the Deck's graphics driver
  in that step and then at every start of the game. Prepare now leaves such
  programs out, and neither Prepare nor the game builds a translation
  whose stage doesn't match. If the driver still crashes while building
  ahead, Homeport notes the shaders it was on, builds again without them
  (at most three tries) and the game starts as usual.
- **Smaller prepared games.** Prepare now ends by removing its build
  files: the game's code written out as C and the compiler's output, kept
  in the game's `recomp` folder until now. Playing doesn't need them, and
  preparing again makes them anew. That's most of the folder: about
  800 MB of Kirby's 1 GB, 1.7 GB for Pokémon Shield, 15 GB for Smash.
  What playing and Homeport read stays (the game's module and data, the
  names for crash reports, the notes on which code patches it was built
  with). Games prepared by earlier versions: Homeport offers once to
  remove theirs (**Remove them** / **Keep them**), and **Troubleshooting
  tools > Remove build files now** does it any time. To keep them (to look
  into a build, or to make a second Prepare of the same game faster), turn
  on **Troubleshooting tools > Keep build files**. By hand: `swrc
  remove-build-files --game "<game folder>"` (`--dry-run` says how much).
- **Make a portable copy…** (a prepared game's **Properties**) writes one
  folder that plays the game without Homeport installed: the game, the
  program that plays it, and `Play.bat` (`play.sh` on Linux and the Steam
  Deck) to start it. Put it on a USB drive or another computer of the same
  kind. You choose where it goes; Homeport checks there's room first and
  shows how far the copy is. The game in Homeport isn't changed; until the
  copy is done you can't play, prepare, move or delete that game (and a
  game that's being played can't be copied). The copy
  has its own saves, inside it (it starts with copies of the ones you
  have), and its own profiles and controller settings; playing it changes
  nothing in Homeport, and save sync doesn't include it. The copy can add
  itself to Steam: `Play.bat --add-to-steam` (`./play.sh --add-to-steam`),
  then restart Steam (on a Steam Deck in Game Mode: Steam button > Power >
  Restart Steam).
- **Steam pictures from SteamGridDB** (optional). Put your own free
  SteamGridDB API key in **Troubleshooting tools** (get one at
  steamgriddb.com > Preferences > API), and **Add to Steam** takes the
  game's grid, wide grid, hero, logo and icon from SteamGridDB, found by
  the game's name. Without a key, or when SteamGridDB doesn't answer or
  doesn't have the game, the pictures are made from the game's icon as
  before (the log says why). Pictures you put in Steam yourself are never
  replaced. The key stays in Homeport's settings file; a portable copy
  doesn't take it along (put one in its `homeport/settings/homeport.json`
  as `{"steamgriddb_key": "..."}` if you want pictures there too).
- **Fixed: Steam Deck "Compile on: My PC" with Super Smash Bros.
  Ultimate, Mario Golf: Super Rush and Civilization VII.** They stopped at
  Build because the linked PC refused one of their compiler settings. The
  PC now takes it; a file that a PC still on 0.4.0 refuses is compiled on
  the Deck instead (the log says so). Update Homeport on both for the
  fastest builds.
- **More privacy and safety.**
  - What you type on a game's keyboard and your profile's name are no
    longer written to the log, only how long the text was. Reports made
    from older logs leave them out too.
  - Preparing a game stops when a file in the dump doesn't have a plain
    file name.
  - Save sync and "Compile on" accept only short messages, and a limited
    number of connections, from computers that aren't linked. Computers
    linked with 0.4.0 keep working.
  - A portable copy leaves out your old reports, marked moments, save
    backups and where your dump is. It still starts with a copy of your
    saves.

## 0.4.0 (22 December 2026)

- **Mods** (for those who want them; hidden under **Advanced** on a
  prepared game's page). Drop-in mods that replace or add game files, as
  downloaded for emulators: a folder with `romfs/` in it, or Atmosphère's
  `atmosphere/contents/<title id>/romfs/`. **Add a mod folder…** copies one
  into the game's `mods` folder (kept when the game is prepared again);
  each mod has an on/off tick box, an order (lower ones win) and Remove.
  Nothing is copied out of the game: Homeport lays the mods' files over the
  game's own when it starts. No mods: the game runs exactly as before.
  Mods can patch the game's code too (60 fps patches and the like):
  `.ips` or `.pchtxt` files in the mod's `exefs/` folder, in Atmosphère's
  `atmosphere/exefs_patches/<name>/`, or loose in the mod's folder. Each
  mod says whether it changes files, patches code, or both. Code patches go
  in when the game is prepared (`swrc recomp --patches <folder>`, matched
  by the code's build ID), so the page says **Code patches changed:
  Prepare again to apply them** when the ones turned on differ from the
  ones the game was prepared with, and names any patch that matches none
  of this game's code (made for another version) instead of failing.
- **Share shader caches with other players**, on by default (untick it on
  the setup page under "Keep Homeport's settings in its own folder", or
  **Menu > Shader sharing** in full screen; Homeport says so once at the
  first start). A game starts with the list of shaders other players'
  copies of the same game and version built, so new areas stutter less the
  first time, and after you play Homeport sends the new ones your game
  built (at most once every 30 minutes per game). Only the game's build id
  and those shader pipeline lists go: no saves, no game files, no names.
  Homeport's own server is built in; like any website it sees your
  internet address while it answers, and it doesn't keep it. Without
  internet nothing changes: the game doesn't wait for the server (the list
  is fetched beside the warm-up), and a send that fails is tried again
  later. Once you untick it, it stays off.
- **Kingdom Hearts HD 1.5+2.5 ReMIX** (the Nintendo Switch 2 edition,
  1.0.0 with no update) starts and plays: Prepare converts the collection's
  menu and all five games (about 75 GB). *Tested on PC:* the menu and its
  358/2 Days theater; Kingdom Hearts Final Mix from a new game to its first
  save point, saving and loading after a restart, and its theater;
  Re:Chain of Memories to Traverse Town; Kingdom Hearts II Final Mix through
  Roxas's first day to the day-2 save point, saving and loading after a
  restart; Birth by Sleep Final Mix to Ventus in the Land of
  Departure; going back to the menu from a game with the same save. Fields
  60 fps, story scenes 30 (as made). *Not tested:* saving in Re:Chain of
  Memories and Birth by Sleep, the rest of each game. *Tested on Steam
  Deck:* Kingdom Hearts Final Mix started directly, 44–53 fps, saving and
  loading (the other games there untested). When it offers to play without
  converting Cloud Version saves, answer Yes. (Fixed on the way: the KH1
  theater's opening froze on one picture; a later program started on its
  own was handed its own data as the menu's.)
- **Bayonetta** (1.1 update needed) starts and plays. *Tested on PC:* the
  opening movie, the title and menus, a new game, saving and continuing
  from a checkpoint, and the whole Prologue's first part (the graveyard
  lessons, Witch Time, Bullet Climax, the graveyard extension and its large
  angel) into its second part (Enzo's car); 55–60 fps in fights, cutscenes
  30. Music, effects and voices play. *Tested on Steam Deck:* 33–45 fps in
  the Prologue, continuing from a save (preparing it on the Deck takes
  about two hours). *Not tested:* Chapter I onward. Good to know: the red "For a quick punch, press X" screen is the
  combat lesson (do the move, then Minus for the next one); after the angel
  carries Enzo off, double-jump through the gap in the fence and jump off
  the cliff. (Graphics: `nvnCommandBufferDownsample` is now carried out;
  Bayonetta copies its finished picture to the screen with it, so
  everything was black before. Its shaders can't be prepared ahead, so its
  draws wait for them the first time instead of being left out.)
- **Pokémon Legends: Z-A** (2.0.2 update needed; the Mega Dimension DLC
  can be added) starts and plays at 30 fps. *Tested on PC:* a new game
  from the start through Lumiose City (the station, picking a starter, the
  first battles, Hotel Z, the Battle Zone at night), the Pokémon Center,
  and catching and battling in Wild Zone 1; saving and continuing; a
  two-hour run stayed steady in memory. *Tested on Steam Deck:* 30 fps in
  Lumiose City in Game Mode. *Not tested:* Rogue Mega battles, the story
  after Wild Zone 1, the Mega Dimension DLC's content, long play while
  moving around, online features. (Fixed on the way: the player was
  missing in character creation; a queue of finished pictures could grow
  by gigabytes when showing them stalled, in any game.)
- **Safer saves.** With a sync folder, a save only comes over once all of
  its files have arrived as listed (each save in the sync folder's
  `saves.json` gets a `manifest`; older Homeports ignore it). A game's save
  list (`saves.json`) and Steam's shortcut list are written whole or not at
  all, so a crash or power cut can't empty them; a damaged list is kept as
  `saves.json.damaged-…`. Sync, LAN sync and Import a save copy the new
  save beside the old one and then swap, so a failure leaves your save as
  it was. Backups skip an unchanged save, so a save that won't load can't
  push the good copies out.
- **All-or-nothing moves, Prepares and updates.** Moving a game to another
  drive deletes nothing while the old folder's files are in use; a Prepare
  that stops part way (cancelled, failed, out of space, Homeport closed)
  leaves the game asking for Prepare again; an update puts every file back
  if one can't be replaced, and slow connections are no longer cut off
  after 10 minutes. Opening Homeport again brings its window to the front
  instead of starting a second one.
- **Full screen and Steam's Game Mode with a controller.** In Game Mode
  Homeport has its own file and folder picker that a controller can use
  (the system one can't be reached there), so every Browse… and Add… works
  without a mouse. The D-pad moves past text fields, and A on one brings up
  Steam's keyboard. Error and Prepare dialogs take the controller and B
  closes them. A new Homeport shows on the home screen. Links that would
  open a browser show the address to type on a phone instead.
- **Player guides:** a [compatibility list](docs/compatibility.md) with
  each game's version and how it runs, a
  [troubleshooting page](docs/troubleshooting.md) and an [FAQ](docs/faq.md).

## 0.3.9 (21 December 2026)

Backups, and a fixed Steam Deck guide.

- **Backups and moved games.** **Add a prepared game…** brings back a
  prepared game's folder (or a folder of them) without preparing again,
  and Homeport finds the games in its games folder by itself after that
  folder was renamed or moved. New option: **Keep Homeport's settings in
  its own folder**, so one folder backs up everything (asked for by a
  tester).
- **Steam Deck guide** starts from the download; building from source moved
  to the end. The first step used to be the source build, which failed for
  players using the download.
- **Report a problem** opens the new #error-reports forum on Discord.

## 0.3.8 (21 December 2026)

Two fixes: Skyward Sword HD's sound and Groove Coaster's newest update.

- **Skyward Sword HD's sound plays at the right speed.** The game mixes its
  sound at 32 kHz and Homeport played that mix as if it were 48 kHz: music
  and effects ran too fast, with gaps (most of all on the Steam Deck). It is
  now converted to 48 kHz. Games that mix at 48 kHz (every other tested game)
  are unchanged. No need to prepare Skyward Sword again for this one.
  *Tested:* PC and Steam Deck (the Deck went from about 66% to 95% of
  real-time sound in the same scene).
- **Groove Coaster: Wai Wai Party!!!!** now also prepares with its newest
  update, 1.0.22 (the one to use); 1.0.21 still works. *Tested on PC:*
  the title, menus, a base-game song and a DLC song played through to the
  result screen at 60 fps with sound. *Not tested:* Steam Deck.

## 0.3.7 (21 December 2026)

Two fixes: Skyward Sword HD's opening and Smash on the Steam Deck.

- **Skyward Sword HD's opening no longer stalls.** Its sound code could aim
  its catch-up one step past the end of its buffer, then go all the way
  round the buffer while holding the sound lock, so the opening froze for
  minutes on a busy PC (about 1 run in 5). Homeport now aims that catch-up
  at the buffer's start, as the game meant. **Press Prepare again** for
  Skyward Sword to get this fix. *Tested:* 40 opening runs on Windows with
  the CPU fully loaded, no stall (before: about 1 in 5). *Not tested:* the
  Steam Deck, and whether it also helps the Deck's sound gaps.
- **Smash Bros. Ultimate on the Steam Deck: one controller is one player.**
  In handheld mode Homeport also offered the console's own controls, which
  Smash counted as a second player moving with the first. *Tested:* on a
  Steam Deck, character select shows one player and a CPU.
- Still open: Skyward Sword HD's sound can have gaps on the Steam Deck.

## 0.3.6 (20 December 2026)

A quick fix for Mario Kart 8 Deluxe on Linux and the Steam Deck.

- **Mario Kart 8 Deluxe's menus no longer hang on Linux and the Steam
  Deck.** The menu preview clips were decoded wrongly there (green noise),
  and the game could be told a new picture was ready before it was, so the
  menu waited forever. *Tested:* on a Steam Deck, 9 of 9 runs played the
  Grand Prix menu's clip and started a race (before: it hung in about half
  the runs), with sound keeping up in a race; on Windows, 7 of 7 runs, as
  before. *Not tested:* the Time Trials, VS and Battle menus, a finished
  race on the Deck.
- Still open: Skyward Sword HD's opening can stall for a few minutes
  (waiting gets past it), and its sound can have gaps on the Steam Deck.

## 0.3.5 (20 December 2026)

Three new games and much less pop-in. Each item says what we have tested
and what we haven't: **the new games have not been tested on a Steam Deck
yet**, so Deck players, please try them and tell us in #test-reports.

**New games**
- **Mario Kart 8 Deluxe** plays with its 4.0.1 update and the Booster
  Course Pass: the menus, Grand Prix and VS races, the pass's courses and
  characters, at 60 fps. *Tested on PC:* Grand Prix 150cc (Mushroom and
  Flower Cups), a VS race on a Booster Course Pass course. *Not tested:*
  Steam Deck, Battle, Time Trials, 200cc and Mirror, local multiplayer.
- **The Legend of Zelda: Skyward Sword HD** plays with its 1.0.1 update,
  with Button-Only Controls (no motion controls needed). *Tested on PC:*
  the opening, Skyloft from the air, Link's room and walking around the
  Knight Academy, at 60 fps. *Not tested:* Steam Deck, Skyloft outdoors,
  the loftwing and Wing Ceremony, sword fights, saving at a statue.
  Please tell us how far you get.
  *Known issue:* the opening sometimes stalls for a few minutes (the
  game is catching up on sound); waiting usually gets past it. We're
  working on it.
- **Groove Coaster: Wai Wai Party!!!!** plays with its 1.0.21 update and
  its DLC packs, at 60 fps with the full score shown. *Tested on PC:*
  songs from the base game and DLC packs. *Not tested:* Steam Deck.

**Less pop-in**
- **New areas no longer pop in the first time you see them.** Homeport
  now prepares every shader of a game in the background when it starts
  and builds anything new on the spot from those pieces, instead of
  leaving it out for a moment. *Tested on PC and Steam Deck:* in Pokémon
  Shield the forest used to pop in for up to 27 frames, now at most one;
  Animal Crossing and Breath of the Wild also have much less pop-in and
  fewer hitches. Thanks to 2phenix9 for the report and videos. Needs a
  recent graphics driver; older drivers work as before.

**Drawing fixes**
- **Skyward Sword HD no longer looks brown and hazy**, and near objects
  are no longer flat dark shapes. When a game cleared only some colour
  channels of a picture (as Skyward Sword does before its fog), Homeport
  cleared all of them. *Tested on PC* against footage of the real game;
  Animal Crossing, Pokémon Shield and Breath of the Wild look the same as
  before. Luigi's Mansion 3 also uses this and looks the same in our test.

**Steam Deck**
- **Breath of the Wild** only drops to 20 fps when it has been slow for a
  while, instead of switching back and forth. Deck players: tell us how
  it feels.
- **Every game spends about 10% less time on its graphics thread**,
  which helps most on the Deck when the game is busy.

**Preparing games**
- With an update, a prepared game now shows the update's version where
  the game displays it (Mario Kart 8 Deluxe said "Ver. 1.0.0"). Prepare
  the game again to get it.
- **Preparing a game needs about half the disk space.** Prepare used to
  keep the game's files twice: the image the game runs from (romfs.bin)
  and a folder with every file unpacked (romfs). Now only the image is
  kept, so a 56 GB game needs about 60 GB, not 115. Games you prepared
  before keep their romfs folder until you prepare them again; you can
  remove it now with `swrc remove-romfs-folder --game "<game folder>"`
  (add `--dry-run` to see how much it frees first).
- **Prepare checks the free space first.** If the drive can't hold the
  game, it stops at once and says how much it needs and how much is free,
  instead of failing part way through a long copy.

## 0.3.4 (19 December 2026)

New games and versions, tested on Windows. **None of this release has been
tested on a Steam Deck yet**: tell us how it goes.

- **Paper Mario: The Origami King** plays, base 1.0.0 or with its 1.0.1
  update: the prologue, the first ring battle and on into Whispering Woods,
  at 30 fps. The right stick aims the 1,000-Fold Arms (no motion controls
  needed).
- **Fire Emblem: Three Houses** (with its 1.2.0 update) is in, but **it hasn't been tested much**:
  we've played the prologue, picked a house and started the first battles,
  plus the Cindered Shadows side story. Please try it and tell us what you
  find.
- **Luigi's Mansion 3** works with its 1.4.0 update.
- **Kirby and the Forgotten Land** now also works with its 1.1.0 update
  (or the base game, as before). Picking "Use" at "connect online?" now
  shows a box explaining online isn't available, instead of seeming stuck.
- **Preparing games is much faster and lighter.** Every generated code file
  used to read a list of every function in the game; Smash's was 192 MB.
  Now each file reads only what it needs: Smash compiles in about half the
  time, and each compiler uses a few hundred MB instead of 3 GB. The first
  Prepare after updating rebuilds a game once.
- **Prepare can't use up all your memory any more:** it waits before
  starting another compiler when RAM runs low.
- **A busy PC no longer builds slower games.** The time limit for slow
  files now counts the compiler's own work, not the clock, and the build
  log lists any file that had to be built with lighter optimisation.
- **Mario Golf: Super Rush:** players and courses stay sharp (the game was
  dropping to a very low resolution); Golf Adventure gets a Mii made from
  your Homeport profile and no longer stays black; courses hold 60 fps.
- **Super Mario 3D World:** less work per frame, aimed at the dips on the
  world map. Local wireless play tested between two copies.
- **Metroid Dread:** a shorter wait before the profile picker when starting
  from Steam.
- **Steam Deck:** the game window shows every frame as it arrives, which
  should make cutscenes and 30 fps games smoother.
- **Zelda: Breath of the Wild:** starts faster, with a "Starting" screen
  instead of a long black one, and fewer stutters. To be honest: on a Steam
  Deck it still drops into the teens when things get busy (spinning the
  camera, jumping), and we're working on making it smoother there.
- Hidden games stay hidden when you move or rename their folder, and the
  hidden count counts each card once.
- **Prepare several games in a row and let them finish overnight.** Tick
  the games in Prepare several... (or use Add to queue / Prepare after this
  one) and Homeport prepares them one at a time. A game that can't be
  prepared is skipped with the reason, and a card at the end says how it
  went. Cancel all stops the current one and empties the queue. Windows
  stays awake while the queue runs.
- **A taller build log.** Show log now uses about a third of the window
  (at least 12 lines) instead of two or three lines.
- Homeport notices when you replace a game's update file, without a
  restart.
- A clearer message when the selected update is the wrong one.
- Steam Deck: one more Wayland case that could crash a game at start is
  handled.
- **Final Fantasy Resonance:** a texture upload could copy old bytes while
  the graphics card was still writing them; Homeport now waits for the card
  first.

## 0.3.3 (18 December 2026)

- **Final Fantasy Resonance: the village fires burn steadily.** In 0.3.2
  they flashed and flickered, with fires vanishing for a frame and square
  patches around them; the far fire pits showed round orange blobs. Tested
  on Windows; not yet on a Steam Deck.

## 0.3.2 (18 December 2026)

- **Final Fantasy Resonance starts and plays, and is looking for testers**
  (with its 1.0.1 update). Tested on Windows: the opening and the village
  with its fires. It hasn't been tested on a Steam Deck yet.
- **Metroid Dread: cutscenes no longer skip frames** on a PC: they play
  smoothly at 60 fps.
- **Civilization VII on the Steam Deck: rivers and lakes no longer show
  square patches.**
- **Rounder, softer profile pictures**, and a new one: an **adventurer you
  can customise** (boy or girl, three hair styles, six hair colours, five
  skin tones), with buttons beside the picture in the list of profiles.
- **Homeport now only prepares the games and versions it supports.**
  Prepare game checks your game and its update before the long steps. A
  game that isn't on the list isn't prepared (vote for it in
  #vote-next-game on our Discord), and the "Try anyway" button is gone. A
  supported game with another update is told which update it needs, for
  example: "Pokémon Legends: Arceus needs update 1.1.1; your files are 1.0.0
  (no update). Add the 1.1.1 update file and press Prepare game again." This
  replaces a crash a second after Play. The versions are in the README's
  list of games. Games you already prepared keep playing as before.

## 0.3.1 (18 December 2026)

- **Steam Deck: games no longer close a few seconds after Play** when the
  system offers Wayland windows (Desktop Mode on a Wayland session, or newer
  Game Mode). Homeport now opens game windows with X11 (XWayland), the way
  it was tested, and says so clearly if no X11 display is available.

## 0.3.0 (18 December 2026)

- **Less stutter the first time you play.** Prepare now adds the graphics
  pipelines our own play of each supported game built (only their settings
  and shader fingerprints), and Homeport builds them in the background from
  the first minute. In Super Mario Odyssey the first kingdom no longer
  stutters for seconds after you arrive.

- **Homeport has a Discord server**: [join here](https://discord.gg/J3yEhxJBUa) to ask
  questions, say what works for you and vote on the next games. There's a
  link at the bottom of the window, in full screen's menu and in Report a
  problem.
- **Five new games start and play, and are looking for testers**: **The Legend
  of Zelda: Breath of the Wild**, **Metroid Dread**, **Unicorn Overlord**,
  **Pokémon Legends: Arceus** and **Sid Meier's Civilization VII** (on
  Windows and a Steam Deck; on a Deck some rivers and lakes show square
  patches for now). The list of games in the README says how far each was tested.
- **Civilization VII: local multiplayer** works between copies on one network
  (**Multiplayer > Wireless**), without a 2K account: two or three players,
  rejoining after a drop, and over a VPN such as Tailscale. 2K's own online
  play isn't available.
- **Pokémon Scarlet and Violet:** plants no longer sometimes disappear while
  an area loads.
- Closing a game now waits for a save in progress to finish.
- The **Make the report** button is now readable.
- **Faster on the Steam Deck.** Games that draw a lot, such as Animal
  Crossing and Pokémon Violet, take much less work there.
- **Echoes of Wisdom: trees have their leaves**, and trunks no longer flicker.
- **The resolution setting is a resolution**: 720p, 1080p, 1440p, 4K
  instead of 1x, 1.33x. It sets how tall a game's picture is, also in games
  that draw at 900p on the console. New setups on a Steam Deck start at
  720p, its screen's height; any other choice still works.
- **A game can stay on the version of Homeport that works for it.** When
  Homeport updates, it keeps the part that plays games from before. If a
  game crashes after an update, Homeport says which version it last worked
  with and asks whether to use that one; everything else stays up to date.
  **More > Homeport version** changes it at any time, in the window and in
  full screen.

- **Errors in plain words.** When something goes wrong, Homeport now says
  what happened and what you can try (disk full, not enough memory, missing
  keys, a dump that doesn't match, and more). **Copy error** copies it, and
  **Report error** copies it too and opens #error-reports in our Discord,
  where you start a private thread that only you and the team can see. Extra details for us are only
  added if you tick the box.
- **Controllers:** Xbox and PlayStation pads now use the button labels you
  see (A is the bottom button), Nintendo pads keep the positions. In full
  screen the controller works right away, without clicking the window
  first, also after a game closes.
- **Games show their icon** in the taskbar.
- **A warning for games that aren't supported yet**, before the long
  Prepare starts. You can still try them (experimental).
- **Breath of the Wild runs lighter**: the part of Homeport that sends its
  drawing to the graphics card does about a third less work per frame.
- **Breath of the Wild: Death Mountain's lava, smoke and the sky's clouds
  look right.** Some of the game's 3D textures were read in the wrong order,
  so lava glowed flat yellow and orange blotches hung over the slopes.

## 0.2.4 (17 December 2026)

- **Steam Deck: Prepare game no longer gets stuck on its last few files.**
  A few of a big game's files (Animal Crossing's, for example) take too long
  at full optimisation, so after 5 minutes Homeport builds them a lighter way.
  On a Steam Deck the slow build wasn't really stopped: it kept running in
  the background for hours and Prepare waited for it. Now it stops, and those
  files finish in minutes. If a Prepare got stuck, update, then press
  **Troubleshooting tools → Single steps → Build**: the files already built
  are kept, so only the last few are made.

## 0.2.3 (17 December 2026)

- **Windows: Prepare game sets up its own compiler.** Homeport now checks
  for a working C compiler before anything else, in a second. If there
  isn't one, it installs Microsoft's free C++ Build Tools itself (once,
  10 to 20 minutes, needs the internet); Windows asks you to allow it, so
  choose **Yes**. You no longer need to install LLVM or Visual Studio
  yourself, and a missing compiler no longer shows up only after the long
  steps. Anyone who already has a compiler sees no change.
- **If Homeport ever closes by itself, it says why the next time it opens**
  (the note is in the log, ready to send us). Before, it closed without a word.
- **Prepare keeps its log** in `prepare.log` in the game's folder, written as
  it goes, so it's there to send us even if Homeport closes partway through.
  Report a problem includes it.

## 0.2.2 (17 December 2026)

- **Steam Deck: Prepare game works with one click.** SteamOS has no
  working C compiler, so preparing a game stopped at "Compiling" with
  hundreds of "'string.h' file not found" errors. Homeport now sets up its
  own compiler the first time (once, about 5 minutes, needs the internet)
  and carries on. Press **Prepare game** again: files already done are kept.
- If a compiler can't work, Homeport now says so before it starts, in one
  line that says what to do, instead of after minutes of errors.

## 0.2.1 (16 December 2026)

- **Mario Golf: Super Rush can be prepared like any other game.** Homeport
  takes the game's hidden code out of its files by itself.
- Cartridge dumps (.xci) without the game's ID in their name: Super Smash
  Bros. Ultimate's and Mario Golf's extra code is no longer skipped.
- Pictures a game draws only once are no longer missed the first time it
  runs: Kirby and the Forgotten Land's menu buttons have their labels.
- Kirby's "Would you like to connect online?": choosing **Use** now says
  that its online features aren't available, and to choose Do Not Use.
- A shader could be missing for a whole run when it was translated twice at
  the same moment (wrong colours).
- Windows: local play and online play no longer lose a message that arrives
  just as Homeport stops waiting for one. A friend's game could be missing
  from the list.
- **Saves away from home.** Two linked computers also sync over a VPN such
  as Tailscale, and Homeport says whether your saves are up to date on both
  before you leave. Syncing is encrypted now. **Link your two computers
  again once, after updating both**: the old link was easier to copy.
- **Online play between homes (experimental).** Pick "Friends in other
  homes" when hosting, then send the invite; Homeport checks the connection
  and says what's wrong. It needs a VPN or forwarded ports. Tried with
  simulated networks only so far: see docs/away-from-home.md, and tell us
  how it goes.

## 0.2.0 (16 December 2026)

Eight more games, a full-screen home made for a controller, and online
play with friends through your own server.

**New games** (the README's table says what was tested in each, and with
which update)

- Pokémon Sword, with The Isle of Armor and The Crown Tundra
- Pokémon Scarlet and Pokémon Violet
- Kirby and the Forgotten Land, also with two players
- Super Mario 3D World + Bowser's Fury
- The Legend of Zelda: Echoes of Wisdom
- Mario Tennis Aces
- Mario Golf: Super Rush (0.2.1 prepares it by itself; 0.2.0 needed an
  extra step by hand)

**Homeport**

- A new look, and a full-screen home made for a controller: on a Steam
  Deck, or on a PC with **full screen**, choose a game, play, and manage
  saves without a mouse.
- Versions sold in pairs (Sword and Shield, Scarlet and Violet) share one
  place in the list.
- A save's picture shows the game, not the black screen it saved on.
- Windows: the window no longer flashes.
- The note beside Updates and DLC says which update each game was tested
  with.

**Online with friends (experimental)**

- **Play online with friends** starts a small server of your own on one of
  your computers; the others on your home network find it and join.
  Super Smash Bros. Ultimate's Quickplay and Battle Arenas work through it,
  and so do visits by Dodo Code in Animal Crossing. It never connects to
  Nintendo's servers.

**Steam Deck**

- Pictures go to the screen through Vulkan, and games that draw a smaller
  picture in handheld mode fill the screen.
- Movies: their pictures are converted on a thread of their own, and
  decoding uses the processor's faster instructions, so they keep pace.
- Sound runs at the Deck's own rate, with fewer gaps.

**Fixes for every game**

- Missing switch statements: more are found when a game is prepared, and
  the movie sound gaps in Scarlet and Violet are gone. Prepare a game again
  to get these.
- Tessellation, storage images, layered and stencil textures, and draws
  that read the picture they are drawing now work. Several new games need
  them.
- Grass and leaves in Pokémon Sword and Shield are cut to shape on every
  graphics card, and their controls stay connected when docked.
- Two shader translators no longer delete each other's files.

**Known problems**

- Kirby and the Forgotten Land asks "Would you like to connect online?" at
  its first start. Choose the left button, whose label shows only once it is
  selected; "Use" just asks again.

## 0.1.0 (9 December 2026)

The first public release. Pokémon Shield, Animal Crossing: New Horizons
and Super Smash Bros. Ultimate are playable on Windows and a Steam Deck;
The Legend of Zelda: Link's Awakening and Super Mario Odyssey are in
progress. What changed since the first build:

- Super Smash Bros. Ultimate joins the games list: tested with update
  13.0.5 on Windows (matches, four players, saving, a two-hour run of
  matches) and a Steam Deck (menus and matches; stages that drew black
  or as huge flat shapes there now draw right).
- Steam Deck: **Compile on: My PC**. A PC linked for save sync (with
  Homeport and LLVM on it) can do the compiling when the Deck prepares a
  game, many times faster: the Deck sends each file and links what comes
  back. The Deck guide also says how to prepare on the Deck alone
  (overnight, plugged in, kept awake).
- **Switch profile** on the game's F1 page starts the game again and asks
  which profile to play as. **Quit** on a Steam Deck now closes the game
  instead of ending in an error.
- Fixes found with Smash that help every game: the console's Mii data
  is in the right places (games that check it no longer skip what
  depends on it), acquire and release memory ordering is kept between
  threads, and saving the pipeline cache no longer stalls a frame.

- Super Mario Odyssey joins the games list (in progress): tested with
  update 1.3.0 on Windows and a Steam Deck, through the opening and the
  Cap Kingdom.
- Steam Deck: after a frame's first 300 draws, the graphics commands
  are handed to the GPU in longer pieces (1,000 draws instead of 300),
  which takes about 3 ms a frame off the busiest thread on Animal
  Crossing's island. `SWRC_CHUNK=300` submits as before.
- Steam Deck: textures the game writes are checked for changes with the
  kernel's help, so the unchanged ones are no longer read through every
  time (12 MB a frame on Animal Crossing's island). `SWRC_NO_TEXTURE_WATCH=1`
  checks as before.
- The Vulkan commands of each render pass are now recorded on a second
  thread, beside the one that translates the game's graphics commands.
  On a Steam Deck this takes about 1 ms a frame off the busiest thread on
  Animal Crossing's island. `SWRC_GPU_THREADS=1` keeps the single thread.
- Animal Crossing 3.0.3: free Nook Miles Tickets, an option in **F1 >
  Game** (off unless turned on, kept between plays). With it on, the
  Nook Stop gives a ticket without taking the 2,000 Nook Miles; other
  things there cost miles as usual. The game has to be prepared again
  for the option to show. F1 > Game can now list options like this one
  that a game's own fixes offer.
- Profile pictures, as on a Switch: each profile has one of eight
  animal faces (cat, dog, bear, rabbit, frog, penguin, owl, fox) on its
  colour. Click the picture in **Profiles** for the next one. It shows
  in Homeport, in the game window's **Who's playing?**, and in games
  that show the console user's picture. It syncs with the name and
  colour.
- Super Mario Odyssey (1.0.0 and its update) is being brought up: not
  supported yet, but it boots, plays its whole opening, and Mario gets up
  and runs about the Cap Kingdom at 60 fps on a PC; it saves and loads.
  After a fall the scene comes back too bright (open). It runs with
  emulated core scheduling (a load crashed now and then without), and
  `swrc shaders` now finds the shaders inside its .szs archives. For this game draws
  wait for their shaders and pipelines (it draws its colour grading table
  once per scene, and a skipped draw left the scene black), and its sead
  heaps always take their lock (Super Odyssey PC Recomp's finding). For
  every game: a controller's sample history starts again when a game
  changes its controller styles (an older SDK's reader waited forever on
  samples that weren't there), and games on the audio renderer's
  revisions before 5 get an answer in their own layout. `SWRC_PRESS` can
  move the right stick (RUP, RDOWN, RLEFT, RRIGHT).
- Animal Crossing with its 3.0.3 update has sound again. Newer games
  send the audio renderer voices in a longer layout (its two filters
  take floats), and every voice update was being dropped. The sound
  output also no longer goes quiet for good when the device can't be
  opened at launch (a Steam Deck just woken from sleep, say) or is lost
  while playing: it tries again every two seconds, and the log says which
  device it opened or why it couldn't.
- Link's Awakening's long-session crash (a frame job's delegate wiped
  by the previous run's late finish) is fixed with LAS Recomp's fix,
  ported: the converted game asks the runtime first at seven places in
  the 1.0.0 and 1.0.1/1.1.0 programs (checked by build ID and
  instruction, so any other build is left alone), which waits for the
  last run's finish before rebuilding the job. A startup hang on PCs
  with few cores (a notify missed by a loader not waiting yet) is fixed
  the same way. `SWRC_LA_JOBS=0` turns it off.
- Fewer black flashes: a render pass that draws into an image a draw
  sampled earlier waits for those reads first. Recording draws costs
  less CPU (fewer allocations and lookups per draw).
- Animal Crossing's opening movie plays at 30 fps on a Steam Deck (it
  ran at about 15): a texture the game writes each frame is moved
  between its tiled layout and rows a run of bytes at a time, not one
  texel at a time. Textures a game sets up again in memory an earlier
  one used are checked in full at their next use, so a new room doesn't
  show the last one's textures garbled on a Steam Deck; and new images
  are prepared outside a render pass, as Vulkan requires (the Deck's
  AMD driver garbled them otherwise).
- Profiles, as on a Switch. Each player has a profile (a name and a
  colour) that is the same in every game and on your linked computers;
  manage them under **Profiles** in Homeport's side panel. A game starts
  with **Who's playing?**, then that profile's saves (in Animal Crossing,
  its islands, plus the others' islands to move in to); **New save** or
  **New island** always makes a save of its own. Every profile is one of
  the console's users in the game, so in Animal Crossing another profile
  can move in to the island. Saves record which profiles play them (shown
  in **Saves…**), and profiles sync with your saves. The players each
  save had before (users.json) become profiles the first time, with the
  same ids, so island residents stay who they were.
- The Legend of Zelda: Link's Awakening (1.1.0, and the base game) is
  in progress: the opening movie plays with its 5.1 sound folded to
  stereo, the title takes L+R, and the game runs at 60 fps on a PC
  (its own frame rate) from file select and the keyboard into Marin's
  house, and at 60 fps on a Steam Deck too. Behind it: the movie draws
  into one of the game's textures, its video decodes on a thread of its
  own (decoding on the game's feeder thread starved the movie's sound
  on a Steam Deck, and the movie crawled), and its decoder paces input
  as a hardware decoder's does; its rooms' tiled light lists are bound
  to the right storage buffers (a fragment shader's storage buffers are
  found through its own stage's descriptor table; with the count and
  list buffers swapped the rooms had pale squares); texture copies and
  clears honour a view's mip level and layer; the display's
  vsync event is a real 60 Hz event (it stayed signalled, and the title
  never took a button); and the console's own controls exist only in
  handheld mode (docked, the game took them as the player picking the
  console up and disconnected every controller twice a second).
  Its job threads take turns on emulated cores, as on a console (two of
  them race over one job; a long session can still crash after an hour
  or two, which is being worked on).
- Who's playing? and Choose a save (in the game window, so on a Steam
  Deck too): name a profile when adding it, Y to rename a profile or a
  save, X to delete one (it asks first; a save's files are kept in the
  game's save_backups folder), B in Choose a save to go back to Who's
  playing?. Each profile sees only its own saves; in Animal Crossing,
  "Move in to another island" lists the other profiles' islands.
- The tagline: "At home on PC. On the go on Steam Deck."
- Pokémon Sword and Shield start again with modules built before
  2 December: party play's controller events (made for Animal Crossing)
  are kept off for them, so they run as they did.
- Animal Crossing: the campfire's flame is whole (it was cut in half: a
  vertex shader's storage buffers are now bound by their NVN index).
- FXAA anti-aliasing smooths jagged edges by default and can be switched off in the in-game Graphics menu.
- Local wireless play over your home network (experimental, off by
  default): `swrc run --local-play`, or `local_play = true` under
  `[network]` in the settings file. Games' "local play" finds and joins
  other computers running Homeport, and consoles or emulators using
  ldn_mitm's LAN mode, on the same network. Both sides need the same game
  update. Windows asks once to let the game through its firewall: allow
  it on private networks. See docs/local-play.md.
- Party play: when a game asks for players (Animal Crossing's party play),
  a **Connect controllers** screen opens; each player presses a button on
  their controller (the keyboard counts as one) and player 1 starts. The
  order they joined in is the player order for the session. Games now see
  each controller in a style they accept (full controller or a pair of
  Joy-Con), only on the player numbers they support, and are told when a
  controller comes or goes.
- Animal Crossing: New Horizons (1.0.0) is playable at a steady 30 fps on
  Windows and on a Steam Deck.
- Updates and DLC: add any number below the game. Homeport recognises each
  file from what's inside it (its ticket or content list), not its name; of
  several updates the newest is applied, and each DLC is served to the game
  as owned add-on content.
- Fixed: dumps with a ticket (eShop updates and DLC) failed to open
  ("unknown signature type"), and an update's RomFS was refused as larger
  than its section.
- Report a problem. In the game's menu (F1, or − and + on a controller),
  **Report a problem here** keeps that moment: the picture, performance
  figures and a copy of your save. In Homeport, right-click a game and
  choose **Report a problem…** (or press it after a crash): you say what
  happened and Homeport makes one zip with what is needed to look into it.
  It never holds your keys or the game's files, your user name is taken
  out of file paths, and nothing is sent until you send the file.
- Prepare game checks every block of the game's files, the update and each
  DLC against the dump's own hashes, and stops if anything differs.
- Fewer stops in the middle of play: the converter now recognises the
  switch statements it used to miss (about 65 in Pokémon Shield and 14 in
  Animal Crossing), each of which stopped the game the first time it was
  reached. Prepare game again to get this.
- Time zones Windows has added recently (for example a province or territory
  that stopped changing its clocks) give games the right local time.
- Steam Deck: the GPU worker needs about 2 ms less a frame in busy scenes
  (guest-buffer copies kept until their own pages change, fewer
  allocations per draw).

### The first build (1 December 2026)

The first version of Homeport. Pokémon Shield (base game) plays at a steady
30 fps on Windows and on a Steam Deck.

- Prepare a game from your own dump (`.nsp` from your account or `.xci`
  from your cartridge): extract, recompile to C, build, with the console
  fonts and the game's shaders prepared ahead of play.
- Game updates (base + update dumps).
- Homeport: a game list with the game's own icon, Choose a save, a save
  manager, save sync between computers (link with a 6-digit code), Add to
  Steam, desktop shortcuts, self-update from a release feed, crash reports.
- In the game: a menu (F1, or − and + on a controller) with controllers,
  graphics (resolution, filtering, screen shape, FSR 1 upscaling, full
  screen), performance figures and debugging tools; the console's software
  keyboard; button prompts in your controller's style.
- Steam Deck: full-screen handheld mode, Game Mode launch, a build script.
