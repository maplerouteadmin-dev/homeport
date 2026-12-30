# Questions people ask

## Does Homeport come with games? Where do I get them?

No. Homeport contains no games, keys or firmware, and it never downloads
any. You dump them yourself from your own Switch, your own cartridges
and your own eShop account (see "What you need" in the
[README](../README.md)).

We can't help you find games, keys or firmware anywhere else. Please
don't post links to them on our Discord or GitHub.

## Is it legal?

We can't give legal advice: the rules differ from country to country.
What we can say:

- Homeport is our own code. It has nothing from Nintendo or any game in it.
- It only works with files you dump from hardware and games you own.
- Sharing games, keys or firmware with other people is not okay, and we
  won't help with it.

If you're unsure about the law where you live, check before you dump.

## Is it an emulator?

No. An emulator runs the game's Switch code while you play. Homeport
translates the game's code once, when you press **Prepare game**, into a
normal PC program, then runs that. That is why preparing takes a while,
and why each game needs its own work.

## Why does Homeport need one exact version of each game?

The translated code is made for one build of the game. A different update
changes the code, so code made for another build would stop a moment after
you press Play. So Homeport checks the version before the long steps and,
if yours is different, tells you which update to add.

Each game and update also has its own fixes, found by playing it. A new
update means checking and fixing again. When we add a newer update, the
list in [compatibility.md](compatibility.md) says so.

Games you already prepared keep playing, even if a later Homeport moves
to another version.

## Do I have to update?

We strongly recommend it. When a new Homeport is out, Homeport shows
**Update required** when it starts. Press **Update now** (A on a
controller); it takes a minute, and your games and saves stay as they are.

Since 0.4.8 you can press **Update later** (B on a controller) instead.
Everything then works as before, but we can't guarantee games will work or
perform well on an old version, and we can only help with problems on the
latest one. A banner offers the update until you take it, and Homeport asks
again the next time it starts. A game or a Prepare is never interrupted
(an update found meanwhile only shows the banner), and games started from
Steam or a shortcut start without waiting.

Homeport never keeps you from playing because it can't go online: without
a connection you play as usual (it says "Couldn't check for updates"). If
the update itself fails, the screen says why, links the download page, and
lets you **Play anyway this time**.

## Why isn't my game supported?

Every game needs its own work before it plays well: some just need
testing, others need weeks of fixes. Ask for yours in #game-requests on
[Discord](https://discord.gg/J3yEhxJBUa) (or give it a thumbs-up there);
#supported-games lists every game Homeport can prepare.

## Will there be an Android (or Mac, or iPhone) version?

Not at the moment. Homeport runs on Windows and Linux PCs (including the
Steam Deck) with a Vulkan graphics card. Other systems would need a
different build of every game and of Homeport's graphics and sound, and
a way to compile games on the device. We'd rather make the PC and Steam
Deck versions work well first.

## What about older Switch games (32-bit games)?

Some early Switch games use 32-bit code, which Homeport can't translate
yet. Support for them is in progress. We don't have a date yet; watch
#announcements on Discord.

## Can I use mods?

Yes, since Homeport 0.4.0. On a prepared game's page, open
**Advanced** (at the bottom of the page; in full screen: the game's menu,
**Advanced: …**) and press **Add a mod folder…**. Pick the mod's folder as you
downloaded and unpacked it for an emulator: one with a `romfs` folder in
it, or Atmosphère's `atmosphere/contents/<title id>/romfs`. Each mod has a
tick box to turn it on or off, and when two mods change the same file the
lower one in the list wins. Mods are kept when you prepare the game again,
and Homeport never changes the game's own files: it lays the mod's files
over them when the game starts.

Mods can also patch the game's code (60 fps patches and the like): `.ips`
or `.pchtxt` files in the mod's `exefs` folder or in
`atmosphere/exefs_patches`. These go in when the game is prepared, so
after adding or turning one on, the page says **Code patches changed:
Prepare again to apply them**. A patch made for another version of the
game is named on the page and left out. There's no mod editor or mod
browser.

Preparing again for a code patch doesn't take as long as the first
Prepare. Homeport keeps the game's compiled code (about as large as the
game's program, a few hundred MB for most games) and compiles again only
the parts the patch changes: minutes instead of hours. Turning a patch
off again gives back the code from before without compiling it. The
other steps of Prepare (copying the game's files, its shaders) still run.
After an update, or with a new compiler, everything is compiled again.
To give that space back: `swrc remove-build-files --all --game "<game
folder>"` (the next Prepare then compiles everything).

**Only use code patches you trust.** A code patch becomes part of the game's
program, and can do anything a program can do on your computer: read and
change your files, or go online. Homeport can't tell a good one from a bad
one. Mods that only replace the game's files (pictures, sounds, text) are
much safer.

## How do I change a game's language?

Homeport's console speaks English (US) unless you choose otherwise (or
your computer's language, when Homeport has it: see below). To change it
for every game, pick **Language** on the Set up page (in full screen: the
menu, **Language**). To change it for one game,
open the game's page, then **Advanced** > **Language** (in full screen:
the game's menu, **Language**); "Use Homeport's setting" is the default.
It applies the next time the game starts.

Games that follow the console's language (most of Nintendo's, Breath of
the Wild for example) start in it. If a game doesn't have that language,
it starts in the closest one it has (English (UK) becomes English (US),
Canadian French becomes French, and so on), and the game's page says so.
Some games ask for their language themselves at the start of a new game
(the Pokémon games) or have it in their own options; a save made in one
language may stay in it.

## Is Homeport itself in my language?

Homeport's own window and full-screen menus come in German, French,
Spanish, Italian and Portuguese (Brazil); Portuguese (Portugal), Latin
American Spanish and Canadian French use the nearest of those. They follow
the same **Language** setting as the games, and on a first start your
computer's language when it's one of these. **Homeport's words**, just
below it, puts Homeport in another language than the games. Japanese,
Korean and Chinese stay English for now (Homeport doesn't have their
fonts yet). Logs, Copy details and problem reports stay in English so we
can read them. Translations can be improved by native speakers in our
Discord.

## Why is my game 30 fps? Can it run at 60?

Homeport runs each game at the speed it was made for. Running faster
needs work for each game. Kirby and the Forgotten Land has it as an
experiment: **60 fps (experimental)** under Advanced on the game's page,
off by default. Only the first stages were tested at 60, not timed
missions, later bosses or two players. A Steam Deck holds 60 in
light areas but drops to the 40s in busy places, such as the first city
street: 30 stays the better choice there. Some other games have 60 fps patches made for emulators; you can add them as a mod (see above). We
haven't tested them, and they can break a game.

## Do I need a powerful PC?

A Windows 10 or 11 PC with a Vulkan graphics card (any GeForce or Radeon
from the last eight years or so), 16 GB of memory and about 20 GB of
free disk for most games. Bigger games need more disk. Preparing is the
heavy part; playing is lighter. See [compatibility.md](compatibility.md)
for how each game runs.

## Can I play a game without Homeport, or on another computer?

Yes: a prepared game's **Properties** has **Make a portable copy…**. It
makes one folder with the game, the program that plays it and `Play.bat`
(`play.sh` on Linux and the Steam Deck); double-click that to play, on
any computer of the same kind, with nothing installed. The copy keeps its
own saves inside it (copies of the ones you had when you made it), so
playing it doesn't change your saves in Homeport. It takes about as much
room as the game.

## Does it work on a Steam Deck?

Yes. Most supported games have been played on a Deck. See
[steam-deck.md](steam-deck.md) to set it up and
[compatibility.md](compatibility.md) for how each game runs there.
Preparing a big game on the Deck is slow; a linked PC can do that part.

## Can I play online?

Not on Nintendo's servers. Some games' online modes work between friends
through a small server Homeport hosts (experimental): Animal Crossing
visits and Smash's Quickplay and Battle Arenas so far. Some games' local
wireless play also works between computers on one network. See the
README's "Online with friends".

## Will my Switch save work?

Yes, for supported games. Export it from your Switch with JKSV or
Checkpoint, or take it from Ryujinx or a yuzu-family emulator, and pick it
in step 4 (**Your save**). Your current save is backed up first.

## Does Homeport collect anything about me?

Not unless you say yes. From 0.4.3 Homeport asks once whether it may send
**game stats**: how smoothly your games run, whether they crash, and the
kind of computer you have. No names, no files, no saves, nothing you type;
off unless you turn it on, and [this page](privacy-stats.md) lists
everything in it.

Otherwise Homeport goes online to check for its own
updates, to install a compiler the first time if one is missing, for
features you turn on yourself (save sync, online play), and for **Share
shader caches with other players**, which is on by default from 0.4.0
(untick it on the setup page, or **Menu > Shader sharing** in full screen,
to turn it off; it stays off). That one sends only the game's build id and
the list of shader pipelines your game built (no saves, no game files, no
names) and gets other players' lists for the same game and version. The
server sees your internet address while it answers, as any website does,
and doesn't keep it. Without internet, games start and play as usual. A problem report only reaches us if you send it.

## Something is broken. What do I do?

Homeport's message says what happened, why, and the steps for your system;
**Open the guide** shows the same steps in
[troubleshooting.md](troubleshooting.md). If they don't help, or the message
says it is a problem in Homeport or that Homeport doesn't know why, press
**Copy details** (or **Send the log**, with game stats on) and ask in #help on
[Discord](https://discord.gg/J3yEhxJBUa) or
[open an issue](https://github.com/maplerouteadmin-dev/homeport/issues/new/choose).
