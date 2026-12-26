# Making a release

A release is a version number, a tag, a Windows zip, a Linux tarball and
the update feed that tells installed copies about it.

## 1. Version and notes

1. Bump `version` in every `crates/*/Cargo.toml` (they move together): the
   self-updater compares `swrc-gui`'s, `swrc run` prints `swrc-cli`'s at
   the top of every log, and the copy of `swrc` kept for games that need an
   older one is named by it (two releases with one number would replace
   each other there).
2. Move the **Unreleased** notes in `CHANGELOG.md` under the new version
   with today's date. Write for players: what they'll notice.
3. Commit, then tag: `git tag -a v0.2.0 -m "Homeport 0.2.0"` and
   `git push --tags`. CI builds and tests the tag.

## 2. Build both platforms

The feed's address is baked into the build, so decide where the files will
live first (below) and pass it:

- Windows: `powershell -File tools\package.ps1 -Feed https://<host>/homeport-feed.json -Report https://github.com/<owner>/<repo>/issues/new/choose -Discord https://discord.gg/<invite>`
  → `dist\homeport-<version>-windows.zip`
- Linux (on the Steam Deck's container or any Linux box with the tools from
  docs/steam-deck.md): `HOMEPORT_UPDATE_FEED=https://<host>/homeport-feed.json HOMEPORT_REPORT_URL=https://github.com/<owner>/<repo>/issues/new/choose HOMEPORT_DISCORD_URL=https://discord.gg/<invite> sh tools/build_linux.sh`
  → `dist/homeport-linux.tar.gz`

`-Discord` / `HOMEPORT_DISCORD_URL` is the Discord server's invite, the whole
address starting with `https://`. Use one that never expires: it stays in
every copy of that release. Without it Homeport doesn't mention Discord.

Then play through the checkpoints for every game in the compatibility
table on both builds (the game's profile lists them) before publishing.

## 3. Publish and the feed

Installed copies download from the feed's addresses over HTTPS, with no
sign-in, so the files must be public. The private repository can't serve
them; use a public **releases** repository (GitHub Releases on it work:
`https://github.com/<owner>/homeport-releases/releases/download/v0.2.0/<file>`).

1. Upload the zip, the tarball and, separately, the individual files the
   feed lists (the updater replaces files one by one): `swrc-gui.exe`,
   `swrc.exe`, `swrc_xlate.exe` for Windows; `swrc-gui`, `swrc`,
   `swrc_xlate` for Linux.
2. Make the feed: `python tools/release_feed.py 0.2.0 https://<host>/v0.2.0 windows=dist/homeport-windows linux=dist/homeport-linux --notes "What changed"`
   → `homeport-feed.json`, listing each file's address and SHA-256, marked
   per platform.
   It also writes `"min_version"`, the oldest Homeport that may still
   play. **Only flagged releases are required** (since 0.4.8): pass
   `--require` (min_version = this version) only for a security fix, a
   server or protocol change, or a bug that breaks games or data.
   Otherwise pass `--min-version` with the current feed's value, so the
   update shows as optional and recommended; the script refuses to guess. An older Homeport shows "Update required"
   at its start (Update now, Update later since 0.4.8, Quit); Update later
   warns, then lets it play with a banner until the next start. Games
   started from Steam never wait for it (since 0.4.8). Offline it isn't stopped (a required update read in the last
   7 days still counts), and after a failed update it may play once anyway.
   `--min-version ""` writes no field (nothing is required); a feed
   without the field changes nothing.
3. Upload `homeport-feed.json` to the fixed address the builds were given.
   Installed copies see the new version at their next start.

## When a release breaks a game

Players can keep that game on the version that worked (More > Homeport
version); `crates/swrc-gui/src/runtimes.rs` has the rules. What that asks of
a release:

- The kept `swrc` runs with the **newest** `swrc_xlate` (80 MB: not kept) and
  the same shader cache, settings and profiles. New fields in the
  translator's jobs, `input.toml` and `profiles.json` have to be ones an
  older `swrc` can do without.
- New `swrc run` options are left out for versions whose `--help` doesn't
  list them, so an option must not be needed for the right save or game.
- Raising `SWRC_ABI_VERSION`, or changing the size of `SwrcCpu` or
  `SwrcHost`, means games prepared from then on can't start with older
  versions (and games prepared before need preparing again); Homeport then
  offers the newest.

## Checklist

- [ ] CI green on the tag
- [ ] version bumped, CHANGELOG moved, tag pushed
- [ ] `git grep DISCORD_INVITE README.md CHANGELOG.md .github` finds nothing (the
  placeholder for the Discord invite, until it is filled in)
- [ ] Windows zip and Linux tarball built with the feed, report and Discord
  addresses
- [ ] checkpoints played on both platforms
- [ ] files and feed uploaded; a fresh install updates itself to it
