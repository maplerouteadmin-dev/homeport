# Tools

## Test gate (`gate.sh`, `gate/`)

`tools/gate.sh` runs the whole test set the same way every time and writes
one result file, `gate-result.txt` (counts per crate, every test that did
not run by name, a RESULT line). On Windows the tests that open network
ports are skipped (`gate/net_tests.py` finds them in the sources; add any it
misses to `gate/net-tests.extra`); `--net` runs them in WSL on a fresh copy
of the commit, `--all` does both. `tools/gate.sh --help` lists the options.
`tools/build_homebrew.sh` builds the homebrew programs the end-to-end
runtime tests use.

## Changelog fragments (`changelog.py`)

One file per change in `changes/` (see `changes/README.md`), gathered into
CHANGELOG.md at release time: `python tools/changelog.py release <version>`.

## Release privacy (`release/`)

The release build scripts, the personal-data scan of packages and of the
public snapshot, and its pattern files: see docs/releasing.md, section 2.

## Disk janitor (`janitor.py`)

`python tools/janitor.py report` lists every worktree (branch, merged,
uncommitted changes, last commit, size, target folder, rig folder, WSL
folder), the folders nobody claims, and what `clean` would delete.
`python tools/janitor.py clean` deletes only four classes of our own
regenerable leftovers (targets of merged branches, generated C and objects
beside a built module, raw .bmp frames, old test temp folders); everything
else is only listed. It warns at 40 GB free. Its folders come from
`tools/janitor.local.json` (untracked; see the top of janitor.py).

## Shader translator (`xlate/`)

`swrc_xlate` turns Maxwell shader code (NVN programs) into SPIR-V for the Vulkan
back end, with Ryujinx's shader translator. Build it with the .NET 10 SDK:

```powershell
dotnet build tools/xlate -c Release -o target/xlate
```

`tools/nuget.config` points the build at nuget.org for the translator's package
dependencies, whatever the machine's global NuGet sources are.

Sources and licences:

- `vendor/ryujinx/`: the parts of Ryujinx 1.3.2 the translator needs
  (`Ryujinx.Graphics.Shader`, `Spv.Generator`, `Ryujinx.Common`), MIT
  (`vendor/ryujinx/LICENSE.txt`), as vendored by totk-pc-recomp
  (github.com/valentderah/totk-pc-recomp, commit 889da4e).
- `xlate/patches/`: totk-pc-recomp's general translator fixes (MIT), applied to
  `vendor/ryujinx`; its TotK-specific patches are not included.
- `xlate/Program.cs`: adapted from totk-pc-recomp's `tools/xlate` (MIT,
  `xlate/LICENSE.totk-pc-recomp`).

## Old vs new runtime (`compare_builds.py`)

Before merging a shared runtime change, boot every prepared game on the
old and the new `swrc` and look at the results side by side:

```powershell
python tools/compare_builds.py --old <old swrc.exe> --new <new swrc.exe> --games-root "<Homeport Games folder>"
```

It prints exit code, frame rate and any fatal/crash/stall line per game and
build, and writes `compare_builds/sheet.png` with the frames saved every
`--every` frames (default 600 of 2400) in old | new pairs. Movies caught at
another moment differ; the sheet is for looking.
