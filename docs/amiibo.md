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

The easiest way is Homeport's **amiibo** page: **amiibo** on the left of
Homeport's window (under Profiles), or **amiibo** in the menu of the
full-screen home screen (controller: the menu button, then A; B goes back).

- It lists the amiibo in the folder by **figure name and series**
  ("Blathers, Animal Crossing"), read from the dump itself. The names come
  from a list built into Homeport; a figure it doesn't know is shown by its
  file name. A file that isn't an amiibo dump is listed with the reason.
- **Add amiibo…** copies `.bin` or `.nfc` files you choose into the folder.
  Each is checked first (the same rules the game uses); a file that isn't
  an amiibo dump is not copied, and the page says why.
- **Remove** takes a file out of the folder, after asking: it goes to the
  Recycle Bin (the trash on Linux), so it can be brought back.
- Each amiibo has a little **picture**: your own, if you put a `.png`,
  `.jpg` or `.webp` with the same name beside the dump (`Blathers.png`
  next to `Blathers.bin`); else the toy's picture from **AmiiboAPI**
  (a community amiibo database; its picture collection is on GitHub at
  N3evin/AmiiboAPI), the pictures Ryujinx shows; else a figure Homeport draws itself, in the series' colours with
  the figure's initials. **Show amiibo pictures (downloads them from
  AmiiboAPI)** is on at first. Homeport then fetches pictures only for
  the amiibo in your folder, when you open the page, sending nothing but
  which figure it is (its amiibo id), and keeps the picture
  in its settings folder (`amiibo_pictures`), so next time works offline.
  Turned off, nothing is downloaded. Homeport itself includes no amiibo
  pictures.
- **Open amiibo folder** opens it in Explorer or your file manager.
- The **key file** line says whether `key_retail.bin` was found (beside your
  `prod.keys`, or in the amiibo folder). **Choose key file…** checks the
  file you pick and copies it into the amiibo folder. Homeport only checks
  it is the amiibo key file; it never shows, logs or sends its contents.

By hand works too:

1. Homeport makes a folder called **amiibo** next to Homeport itself
   (beside the `games` folder), with a short README in it, when you first
   open the amiibo page or start a game.
2. Put your `.bin` (or Flipper `.nfc`) files in it.
3. Start the game again. (Games only get a reader once there's at least one
   dump in the folder; with an empty folder nothing changes.)

## Tapping an amiibo in a game

1. In the game, go to where it asks you to touch an amiibo.
2. Open Homeport's menu: **F1** on a keyboard, or **−** and **+** together
   on a controller (on a Steam Deck too).
3. On the **Game** page choose **amiibo** (it's there in games that use
   amiibo), then pick one from the list with the D-pad or stick and press
   **A**. The list shows each figure's name and series; the one on the
   reader now is marked "on the reader". The menu closes and the game sees
   the amiibo on the reader. Without `key_retail.bin` the page says so in
   one line: the game sees which amiibo it is, but can't read or save its
   data.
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
