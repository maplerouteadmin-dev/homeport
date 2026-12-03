# Making a release

A release is a version number, a tag, a Windows zip, a Linux tarball and
the update feed that tells installed copies about it.

## 1. Version and notes

1. Bump `version` in every `crates/*/Cargo.toml` (they move together), or
   at least `crates/swrc-gui/Cargo.toml`: the self-updater compares that
   one, and `swrc run` prints it at the top of every log.
2. Move the **Unreleased** notes in `CHANGELOG.md` under the new version
   with today's date. Write for players: what they'll notice.
3. Commit, then tag: `git tag -a v0.2.0 -m "Homeport 0.2.0"` and
   `git push --tags`. CI builds and tests the tag.

## 2. Build both platforms

The feed's address is baked into the build, so decide where the files will
live first (below) and pass it:

- Windows: `powershell -File tools\package.ps1 -Feed https://<host>/homeport-feed.json -Report https://github.com/<owner>/<repo>/issues/new/choose`
  → `dist\homeport-<version>-windows.zip`
- Linux (on the Steam Deck's container or any Linux box with the tools from
  docs/steam-deck.md): `HOMEPORT_UPDATE_FEED=https://<host>/homeport-feed.json HOMEPORT_REPORT_URL=https://github.com/<owner>/<repo>/issues/new/choose sh tools/build_linux.sh`
  → `dist/homeport-linux.tar.gz`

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
3. Upload `homeport-feed.json` to the fixed address the builds were given.
   Installed copies see the new version at their next start.

## Checklist

- [ ] CI green on the tag
- [ ] version bumped, CHANGELOG moved, tag pushed
- [ ] Windows zip and Linux tarball built with the feed address
- [ ] checkpoints played on both platforms
- [ ] files and feed uploaded; a fresh install updates itself to it
