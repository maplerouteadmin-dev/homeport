# Game stats: what is sent, and why

Homeport can send us a short list of numbers after you play a game or
prepare one. **It is off until you say yes.** Homeport asks once. Close the
question without an answer and it asks one more time at the next start,
then never again. No stays no.

## Why

We only use the numbers to improve performance and fix problems, and they
really help: we can't test every game on every computer ourselves. When
something fails, the report says what we need to find out why, so we can
fix it and help you. They
show us which games run badly or crash, and on what kind of computer, so we
know what to fix first. In Homeport the question is called **Help make
Homeport better?**

## What is sent

After every game you play, however short (a game that stops soon after it
starts is what we most need to know about):

- Homeport's version, and Windows, Linux or Steam Deck, with the system's
  version: Windows' build number (such as 26100), or the Linux
  distribution (from a fixed list, else "other") and its version, and
  Linux's own version (such as 6.11).
- The kind of processor (its series, such as "AMD Ryzen 7 5000", not the
  exact model) and memory as 8, 16, 32 or 64 GB.
- The graphics card, if it is a common one (else only "other NVIDIA",
  "other AMD" or "other Intel"), and its driver's main version number.
- The game and its update. For a game or update Homeport doesn't support
  yet, only its title ID (the 16-character code every Switch game has) and
  its version number, so we can see which games people would like next.
  Nothing else about it: never its name, file or folder. Of a collection,
  only the collection.
- How long you played: under a minute, one to two minutes, or to the
  nearest 5 minutes (at least 5), and never more than 4 hours. Whether the
  game got as far as its first picture, and if not, how far its start got
  (one word from a fixed list, such as "window" or "shader step") and
  after how many seconds.
- Whether any mod was on (yes or no, never which).
- Docked or handheld, and the picture's scale.
- The game's normal frame rate, yours (the middle, the slowest tenth and
  the lowest, freezes left out), and how much of the time it was too slow.
- How many freezes there were and how long the longest was, how many
  shaders were made while you played, the most graphics memory used, and
  the seconds until the first picture. All rounded.
- How it ended: closed, crashed, or stopped from outside. For a crash, its
  kind (from a fixed list: bad memory access, illegal instruction, division
  fault, stack overflow, game stopped itself, code not prepared, homeport
  stopped, out of memory, graphics memory full, graphics card lost, aborted,
  unknown) and the place in the game's or Homeport's own code, as a number;
  for a crash in the game's code, also up to six places in the game's code
  that led there, as numbers; for a crash outside the game's own code, also
  which part of Homeport was at work, from a fixed list (graphics, sound,
  start-up, files, input, other).

After preparing a game (or trying to prepare one Homeport doesn't support):
the version, system, processor, memory and game as above, how many minutes
it took, and if it failed (or you pressed Cancel), at which step and why
(both from fixed lists, with what the system said, such as "access
violation" or "sigkill"; when Windows' automatic compiler setup failed,
which part of it, such as "setup download failed"). When it stopped because the drive was too small:
how many GB the game needed and how many were free, rounded (whole GB up
to 20, then to 5 GB). And to find out why it failed:

- the step's exit code (a number);
- for a build, the C compiler (clang, gcc, MSVC or clang-cl) and its main
  version, and the number of the converted-code file that failed (such as
  41 for swrc_funcs_41.c, never a folder or a name);
- free memory when it failed, the least there was during the step, and
  the most the step's own program used, in whole GB;
- free space on the drive of the game's folder (rounded as above).

## Sending a log (only when you choose to)

When something fails, the error window has **Send the log**. It first
shows you exactly what would be sent: the end of what Homeport's steps (or
the game) wrote, at most 48 KB, with your user name, home folder, every
folder and file name (except the names of Homeport's own files, such as
swrc_funcs_41.c), your computer's name, network addresses, host names,
links and anything like an email address replaced by placeholders such as
`<user>`, `<path>` and `<ip>`. Read it, and send it or cancel. Sent, it goes
with that error's report (the numbers above) to the same private channel,
as a text file, and is deleted after 30 days like the reports. The server
takes the names and addresses out again, and doesn't keep the log itself.
It takes at most three logs an hour from one internet address. Nothing is
sent unless you press Send, and only if game stats are on.

You can read a real example in Homeport: **See exactly what is sent**, in
the question and beside the switch.

## What is never sent

Your name, your computer's name or any account; folders, file names or
saves; anything you type; pictures; logs (unless you send one yourself, as
above); which mods you use; a list of your
games; the time of day; where you are or your language; serial numbers. No
number that stands for you or your computer is made or sent, so nothing in
two reports says they came from the same person. The one exception is your
own choice: linking Homeport to Discord, below.

**What we can't promise:** a report says what kind of computer you have and
which game you played. While few people use Homeport, that can be rare
enough for someone who already knows your computer to guess that a report
is yours. That's why the numbers are rounded and rare hardware is only
"other".

## Linking Homeport to Discord (only if you choose to)

Linking is separate from game stats and off unless you do it yourself, on
Homeport's **Discord** page. What you get: if a build fails or a game
crashes, we see whose it is and can message you on Discord with the fix,
so you don't have to write a report; you can ask to be told when the fix
is out; and help is faster, because we already know the device and what
went wrong.

How it works, and what it changes:

- When you press **Link this device**, Homeport makes a random link number
  for this install (32 random digits and letters; nothing of your computer,
  your name or your folders is in it) and keeps it in its settings. Our
  server gives a one-time code for it, good for ten minutes. You give the
  code to the Homeport bot on our Discord server (`/link CODE`, or its
  **Link with a code** button). That ties the install to your Discord
  account.
- From then on, and only then, Homeport sends the link number along with
  each game stats report (beside the report, not in it). So for a linked
  install **we can tell which reports are yours.** That is the point of
  linking, and the opposite of the rule above. What a report says doesn't
  change.
- Our server keeps, in a private file: a scrambled form of the link
  number, your Discord account's number, the kind of device (Windows PC,
  Linux PC or Steam Deck), its Homeport version, whether you asked for fix
  notices, and, for 14 days, the report lines of failures that look like
  Homeport's fault (not your own setup's), so the team can follow up. The
  reports kept for 30 days stay as they are, without the link.
- In the private stats channel a linked install's failure is marked
  "linked player". Who it is, the team sees in a private staff channel.
  Nothing about links is shown to other players or served by the server
  to anyone but you: Homeport itself is only told "linked", this device's
  label, and the labels and versions of your other linked devices.
- The bot answers you privately. It does not message or mention you by
  itself; a person on the team decides to write to you. **Notify me when
  my problem is fixed** (`/notify on`) asks us to tell you about fixes.
- Game stats must be on: without reports there is nothing to see.

**Unlink any time:** on the Discord page (**Unlink this device**), or on
Discord with `/unlink` (one device or all) or the **Unlink all** button.
The server deletes the device, its kept failure lines and, with your last
device, your account's number and notice setting, at once. Homeport then
forgets the link number; linking again makes a new one. Posts already in
the private channels go after 30 days like the others.

Homeport offers linking once at its first start or after the update that
brought it, once on the home screen after your first prepared game, and
beside an error. Say no and those offers don't come back.

## Where it goes, and for how long

- From Homeport to our own server, over an encrypted connection. The server
  sees your internet address while it answers, as any website does. It keeps
  a scrambled form of it in memory for ten minutes, so that nobody can flood
  it, and never writes it down.
- Each report is posted to a private Discord channel only the Homeport
  team can read; we keep them 30 days. The post is made by the server from
  the report's numbers and fixed words, one message per report as it comes
  in (several together when many come at once), plus one line a day with
  the day's totals. Discord shows when each post was made, so the team
  can see about when a report arrived. After 30 days the server deletes its
  posts from the channel.
- The server keeps the reports themselves for **30 days** too, with the
  date only, sorted so that the order they came in is lost. Then it deletes
  them. Longer than that it keeps only a list of the kinds of crash seen
  before (the game, the versions, the kind, the place in the code and the part
  of Homeport), so
  that a new kind can be marked as new.

Because nothing says which reports are yours, we can't find or delete them
for you after they are sent. (For a linked install, unlinking deletes what
ties them to you.)

At most six Prepare reports a day are sent, plus one for each game you
play, after a game or when Homeport starts, never while a game runs. Without internet they wait on your computer for up
to a week and are then deleted.

## Turn it off (or on)

- In the window: **Set up a game**, untick **Send game stats**.
- In full screen: **Menu > Game stats**.

It works at once, and deletes the reports that weren't sent yet. If a later
version of Homeport wants to send something more, it asks again first.
