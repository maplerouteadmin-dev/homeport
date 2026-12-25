# Game stats: what is sent, and why

Homeport can send us a short list of numbers after you play a game or
prepare one. **It is off until you say yes.** Homeport asks once. Close the
question without an answer and it asks one more time at the next start,
then never again. No stays no.

## Why

We only use the numbers to improve performance and fix crashes, and they
really help: we can't test every game on every computer ourselves. They
show us which games run badly or crash, and on what kind of computer, so we
know what to fix first. In Homeport the question is called **Help make
Homeport better?**

## What is sent

After every game you play, however short (a game that stops soon after it
starts is what we most need to know about):

- Homeport's version, and Windows, Linux or Steam Deck.
- The kind of processor (its series, such as "AMD Ryzen 7 5000", not the
  exact model) and memory as 8, 16, 32 or 64 GB.
- The graphics card, if it is a common one (else only "other NVIDIA",
  "other AMD" or "other Intel"), and its driver's main version number.
- The game and its update. For a game or update Homeport doesn't support
  yet, only its title ID (the 16-character code every Switch game has) and
  its version number, so we can see which games people would like next.
  Nothing else about it: never its name, file or folder. Of a collection,
  only the collection.
- How long you played: "under 2 minutes", or to the nearest 5 minutes (at
  least 5), and never more than 4 hours.
- Whether any mod was on (yes or no, never which).
- Docked or handheld, and the picture's scale.
- The game's normal frame rate, yours (the middle, the slowest tenth and
  the lowest, freezes left out), and how much of the time it was too slow.
- How many freezes there were and how long the longest was, how many
  shaders were made while you played, the most graphics memory used, and
  the seconds until the first picture. All rounded.
- How it ended: closed, crashed, or stopped from outside. For a crash, its
  kind (from a fixed list) and the place in the game's or Homeport's own
  code, as a number.

After preparing a game (or trying to prepare one Homeport doesn't support):
the version, system, processor, memory and game as above, how many minutes
it took, and if it failed, at which step and why (both from fixed lists). When it stopped because the drive was too small:
how many GB the game needed and how many were free, rounded (whole GB up
to 20, then to 5 GB).

You can read a real example in Homeport: **See exactly what is sent**, in
the question and beside the switch.

## What is never sent

Your name, your computer's name or any account; folders, file names or
saves; anything you type; pictures; logs; which mods you use; a list of your
games; the time of day; where you are or your language; serial numbers. No
number that stands for you or your computer is made or sent, so nothing in
two reports says they came from the same person.

**What we can't promise:** a report says what kind of computer you have and
which game you played. While few people use Homeport, that can be rare
enough for someone who already knows your computer to guess that a report
is yours. That's why the numbers are rounded and rare hardware is only
"other".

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
  before (the game, the versions, the kind and the place in the code), so
  that a new kind can be marked as new.

Because nothing says which reports are yours, we can't find or delete them
for you after they are sent.

At most six reports a day are sent, after a game or when Homeport starts,
never while a game runs. Without internet they wait on your computer for up
to a week and are then deleted.

## Turn it off (or on)

- In the window: **Set up a game**, untick **Send game stats**.
- In full screen: **Menu > Game stats**.

It works at once, and deletes the reports that weren't sent yet. If a later
version of Homeport wants to send something more, it asks again first.
