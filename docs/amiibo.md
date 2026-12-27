# amiibo

Homeport can use your own amiibo dumps in games that read amiibo, the way
other emulators do. Homeport never includes or downloads amiibo or keys:
you dump them from figures, cards and a console you own.

## What you need

- **Your amiibo dumps**: `.bin` files, one per figure or card. The usual
  size is 540 bytes; 532-byte and 572-byte dumps, and dumps padded with
  zeros to a larger size, work too. A file Homeport doesn't recognise is
  named in the menu when you pick it ("this file isn't an amiibo dump
  Homeport knows"), and nothing else happens.
  Flipper Zero `.nfc` files of an amiibo (NTAG215) work as they are: put
  them in the folder too. Both forms work: encrypted dumps
  as they come off the figure, and decrypted ones (made with amiitool).
- **For encrypted dumps: your `key_retail.bin`** (the amiibo key file,
  160 bytes, dumped from your console). Put it next to your `prod.keys`
  (the one you chose in Homeport's Keys step), or in the amiibo folder.

Without `key_retail.bin`, a game can still see *which* amiibo you tapped
(the character and series), so games that only unlock something for a
character work. Games that read or save data on the figure (a fighter's
level, a villager's details) can't: the game sees a figure with no saved
data, and anything it saves is lost when you quit. The in-game menu says
so when you tap one.

## Setting it up

1. Start a game once. Homeport makes a folder called **amiibo** next to
   Homeport itself (beside the `games` folder), with a short README in it.
2. Put your `.bin` (or Flipper `.nfc`) files in it. Their file names are what you see in the
   game's menu, so name them after the figure (for example `Isabelle.bin`).
3. Start the game again. (Games only get a reader once there's at least one
   `.bin` in the folder; with an empty folder nothing changes.)

## Tapping an amiibo in a game

1. In the game, go to where it asks you to touch an amiibo.
2. Open Homeport's menu: **F1** on a keyboard, or **−** and **+** together
   on a controller (on a Steam Deck too).
3. On the **Game** page choose **amiibo** (it's there in games that use
   amiibo), then pick one from the list with the D-pad or stick and press
   **A**. The menu closes and the game sees the amiibo on the reader.
4. To take it off, open the menu again and choose **Remove amiibo**.
   Choosing another one takes the first off and puts the new one on.

## What the game saves

When a game saves to an amiibo, Homeport writes it to a copy for that game
only, in the game's folder (`amiibo_data`, one file per figure, named after
its serial number). **Your own `.bin` file is never changed.** The next
time you tap the same figure in that game, it reads the copy, so its
progress is still there. Another game, or another emulator, still sees your
original dump.

The copy is an ordinary amiibo dump: to use it elsewhere, copy it out of
`amiibo_data`. To start over with a figure in one game, delete its file
there. (These copies are not part of save sync between computers yet.)

## Not supported yet

- Changing an amiibo's owner or nickname (the console's amiibo settings).
  The owner a game sees is your profile's Mii.
- Raw NFC cards and other tag types (only amiibo).
- Portable copies made with "Make a portable copy" don't pass the amiibo
  folder along yet.
