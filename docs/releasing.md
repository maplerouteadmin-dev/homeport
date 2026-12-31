# Making a release

A release is a version number, a tag, a Windows zip, a Linux tarball and
the update feed that tells installed copies about it.

## 0. The test gate

Run `tools/gate.sh --all` on the commit to be tagged (Windows; the tests
that open network ports run in WSL). It waits for 8 GB of free memory,
builds and runs every test the same way each time and writes
`gate-result.txt`: the commit, exact counts per crate, and every test that
did not run, by name. Its last line is the result:

- `PASS`: everything ran and passed.
- `PASS-WITH-GAPS`: nothing failed, but some tests did not run (no GPU,
  a homebrew program not built) or were skipped. Each is listed; say why
  in the release handover.
- `FAIL` or `INCOMPLETE`: no release.

Quote the file's `## Total` lines in the release handover. Before the
gate, build the homebrew test programs once with `tools/build_homebrew.sh`
(devkitPro): when all of them are built the gate requires them, and a
missing one fails instead of counting as passed. `tools/gate.sh --help`
lists the options (`-p <crate>` for a quick partial run, which is never a
release gate).

## 1. Version and notes

1. Bump `version` in every `crates/*/Cargo.toml` (they move together): the
   self-updater compares `swrc-gui`'s, `swrc run` prints `swrc-cli`'s at
   the top of every log, and the copy of `swrc` kept for games that need an
   older one is named by it (two releases with one number would replace
   each other there).
2. Gather the changelog fragments: `python tools/changelog.py release
   <version> --intro "One line about the release."` writes every
   `changes/*.md` into `CHANGELOG.md` under the new version with today's
   date and deletes them (see `changes/README.md`; branches add a fragment
   instead of editing `CHANGELOG.md`, so merges don't conflict and nothing
   is renumbered when a hotfix goes first). It prints the announcement
   skeleton, the games to prepare again, and whether the update must be
   required. `python tools/changelog.py preview` shows it without changing
   anything. Write for players: what they'll notice.
3. Every game whose conversion changed in this release (its
   `games/<id>.recomp.toml`, hook sites or fixes in swrc-recomp, anything
   that needs Prepare again) gets a line in `CHANGES` in
   `crates/swrc-profiles/src/conversion.rs`: its conversion version plus
   one, the release, and a few words on what Prepare again gets (with
   their translations in `crates/swrc-gui/lang/*.json`). Homeport then
   tells players who prepared it before. Compare with the games
   `tools/changelog.py` lists to prepare again.
4. Commit, then tag: `git tag -a v0.2.0 -m "Homeport 0.2.0"`. The gate
   (section 0) is what tests the tag; CI runs only on master pushes and
   pull requests.

## 2. Build both platforms

The release builds hide this computer's folders in the programs: both
`tools/package.ps1` and `tools/build_linux.sh` map the source folder,
`CARGO_HOME` and `RUSTUP_HOME` to `/homeport`, `/cargo` and `/rustup`
(`--remap-path-prefix`, and `-ffile-prefix-map` for C). Then every package
and the public snapshot are scanned for personal data. The scripts in
`tools/release/` do all of it:

- `bash tools/release/build_windows.sh <version>`: the Windows package,
  then the scan of the zip.
- `bash tools/release/build_linux_wsl.sh <version>`: the Linux package in
  WSL, in a fresh folder with a fresh cargo registry, the source checked
  against git's hashes and the toolchain against its manifest, then the
  scan of the tarball.
- `python tools/release/mkpub.py --private <repo> --new <tag> --old
  <previous private tag> --public <public snapshot repo>`: stages the
  release onto the public snapshot and scans the staged diff.

Each stops with `PRIVACY SCAN FAILED` and the hits; nothing is published
until every hit is understood. The scan (`tools/release/privacy_scan.py`)
has built-in pattern classes (home folders, WSL mounts, private and VPN
address ranges, tailnet names, Discord webhooks, private keys, e-mail
addresses) plus this computer's own words from
`tools/release/private-patterns.txt`, which is never committed (in
`.gitignore`; copy `private-patterns.example`). Without that file the
scan doesn't run and the build scripts refuse to build. Harmless hits are
allowed in `privacy-allow.txt` (generic, committed) and
`privacy-allow.local.txt` (this computer's public strings, untracked). The
addresses below come from `tools/release/local.env` (untracked; copy
`local.env.example`).

By hand, the same builds are:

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
   `swrc.exe`, `swrc-server.exe`, `swrc_xlate.exe` and `SDL3.dll` (since
   0.4.20; a file the feed lists that isn't there yet is simply added) for
   Windows; `swrc-gui`, `swrc`, `swrc-server`, `swrc_xlate` for Linux.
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
4. Upload `homeport-support.json` (tools/release/build_windows.sh writes it
   beside the zip; by hand: `cargo run -p swrc-profiles --bin
   homeport-support-table -- 0.4.20 > homeport-support.json`) to the same
   release. The shared warm-up and game stats server reads the **latest**
   release's copy at start-up, every 6 hours, and within 10 minutes of a
   player asking about a game it doesn't know, so new games work there
   without rebuilding it. A release without the file leaves the server on
   the last table it read (or the one it was built with).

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

- [ ] `tools/gate.sh --all` on the tagged commit: `PASS`, or
  `PASS-WITH-GAPS` with every gap explained; its totals quoted in the
  release handover
- [ ] version bumped, `tools/changelog.py release` run, tag made
- [ ] each game to prepare again has its conversion version bumped
  (`crates/swrc-profiles/src/conversion.rs`)
- [ ] `git grep DISCORD_INVITE README.md CHANGELOG.md .github` finds nothing (the
  placeholder for the Discord invite, until it is filled in)
- [ ] Windows zip and Linux tarball built with the feed, report and Discord
  addresses, by `tools/release/build_*.sh`: both say `PRIVACY SCAN CLEAN`
- [ ] public snapshot staged by `tools/release/mkpub.py`: `PRIVACY SCAN CLEAN`
- [ ] checkpoints played on both platforms
- [ ] files and feed uploaded; a fresh install updates itself to it
