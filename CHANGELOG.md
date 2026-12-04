# Changelog

Each release of Homeport gets an entry here; the version is the one in
`crates/swrc-gui/Cargo.toml` (the self-updater compares it). See
docs/releasing.md for how a release is made.

## Unreleased

- FXAA anti-aliasing smooths jagged edges by default and can be switched off in the in-game Graphics menu.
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
