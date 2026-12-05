# Changelog

Each release of Homeport gets an entry here; the version is the one in
`crates/swrc-gui/Cargo.toml` (the self-updater compares it). See
docs/releasing.md for how a release is made.

## Unreleased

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

## 0.1.0 (unreleased, 1 December 2026)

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
