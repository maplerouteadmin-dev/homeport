# Homeport for developers

Homeport is built from the `switch-recomp` toolchain in this repository:
`swrc` (extract, recompile, build, run) and `swrc-gui` (Homeport). This
page is the map. The other documents:

- `docs/process.md`: how to bring up a new game, step by step.
- `docs/debugging.md`: every `SWRC_*` switch, grouped by what it's for.
- `docs/worklog.md`: what was done and measured, in order (the project's
  memory); `docs/roadmap.md`: what's next.
- `docs/steam-deck.md`, `docs/releasing.md`, `tools/README.md`.
- `docs/history/`: the original milestone brief and old hand-offs.

`switch-recomp` statically recompiles Nintendo Switch software to native PC
code. Users supply keys dumped from their own console and NSP files dumped
from their own cartridges or account. This project contains no keys,
firmware, title data, or links to those materials, and never downloads any.
Personalized tickets need console-private cryptographic material and are
deliberately unsupported. Do not commit keys, tickets, archives,
executables or extracted game data; the tests construct only small
synthetic buffers with deterministic test keys.

## Build

Install Rust (the version in `rust-toolchain.toml` is picked up), a C
compiler for the generated code (Visual Studio Build Tools with C++;
`swrc check-compiler` then sets up Homeport's own `clang-cl`, which builds
games several times faster, see crates/swrc-recomp/src/fastcc.rs; on
Linux gcc or clang), and the .NET 10 SDK for the shader translator (`tools/README.md`).

```powershell
cargo build --release
cargo test
cargo clippy --workspace --all-targets --no-deps -- -D warnings
cargo fmt --check
```

CI (`.github/workflows/ci.yml`) runs exactly these on Windows and Linux.
The binaries are `target/release/swrc(.exe)` and `swrc-gui(.exe)`; keep
them together, with `swrc_xlate` beside them (`tools/package.ps1` and
`tools/build_linux.sh` assemble a release folder).

## The crates

| Crate | What it is |
|---|---|
| `swrc-formats` | Readers for the console's file formats, streaming (NSPs are many GB): keys, PFS0, NCA (XTS header, CTR sections, BKTR patches for updates), tickets, NSO → ELF, RomFS. |
| `swrc-recomp` | The AArch64 → C recompiler: loads the ExeFS modules as Horizon's loader places them, finds functions (entry, symbols, `bl` targets, code pointers, config), lifts every reachable instruction into C over an explicit `SwrcCpu`, and builds the result with the host C compiler (`compile.rs`). |
| `swrc-runtime` | The Horizon runtime the recompiled module runs on: guest memory, system calls, threads, IPC, the services, the GPU (NVN → Vulkan), audio, input, the window and the in-game menu. |
| `swrc-cli` | `swrc`: info, extract, control, fonts, shaders, recomp, build, run. |
| `swrc-profiles` | Player profiles (profiles.json beside Homeport's settings): ids, names, colours, merging between machines, which profiles play each save (`players` in saves.json), and making profiles of the players earlier versions kept in each save's users.json. Used by `swrc run` and Homeport. |
| `swrc-gui` | Homeport: the game list, preparing, Choose a save, save management and sync, Steam and shortcuts, self-update. |

## The pipeline (`swrc`)

```text
swrc extract --keys prod.keys --nsp game.nsp|game.xci [--update update.nsp] --out game
swrc fonts   --keys prod.keys --firmware <emulator's firmware folder> --out game/fonts
swrc shaders --romfs game/romfs.bin --out game/shader_cache
swrc recomp  --input game/exefs --out game/recomp [--config game.toml]
swrc build   --recomp game/recomp                     # -> recomp/game.dll (.so)
swrc run     --module game/recomp/game.dll --romfs game/romfs.bin --shared-fonts game/fonts --saves game/save
```

Homeport runs the same commands (`crates/swrc-gui/src/main.rs`,
`commands()`), so anything Homeport does can be done by hand.

- `--nsp` takes an `.nsp` (a PFS0 with NCAs and tickets) or an `.xci` (a
  game card image: `swrc_formats::xci` reads the secure partition's NCAs;
  an update carried on the card is used as the update).
- `extract` writes `meta.json`, the ExeFS (raw NSOs, `main.npdm`, and an
  ELF per NSO for Ghidra), the RomFS image (`romfs.bin`), and `control/`
  (the game's name and icons). `--browse` (or `SWRC_BROWSE=1`) also
  unpacks every RomFS file into `romfs/` to look through: as much space
  again, and nothing in Homeport needs it (`shaders` and `nros` read
  `romfs.bin` in place). Before writing anything it checks that the drive
  has room (`swrc check-space` takes the same arguments and only checks;
  `SWRC_NO_SPACE_CHECK=1` skips it). `swrc remove-romfs-folder --game
  <folder> [--dry-run]` removes the `romfs/` copy earlier versions left. With `--update`, the update's ExeFS replaces the
  base one and its RomFS is the base RomFS patched through BKTR.
- `recomp` writes one C function per guest function (`swrc_funcs_N.c`), the
  address table for indirect calls, the module image, `swrc_modules.json`,
  and `recomp_report.json` (coverage, unsupported encodings, unresolved
  `br`, imports). Supported: the A64 integer set, loads/stores including
  exclusives, user-mode system registers, scalar floating point and the
  Advanced SIMD subset games use; unsupported instructions become
  `swrc_unimpl` traps and are counted. The config file:

  ```toml
  load_base = 0x8000000
  functions = [0x8001234]          # extra function entry points
  skip = [0x8005678]               # call swrc_stub() instead of translating
  pointer_scan = true
  [[jump_tables]]                  # targets of a computed `br`
  branch = 0x8002000
  targets = [0x8002010, 0x8002020]
  ```

- `build` compiles the C one file per process on every core (incremental
  by file; the compiler and flags are part of the rebuild stamp) and links
  the module with a map, so a host crash can be named in guest terms.
- `build` is incremental by content (`swrc_recomp::incremental`): each
  object is listed in `swrc_build_manifest.txt` with a fingerprint of its
  C file, the local headers it includes (recursively), the compiler (path,
  size, time, `--version`, the `cc` crate's arguments and environment, so
  the Windows SDK), every flag and the target, plus the object's size and
  SHA-256. A file is compiled only when its fingerprint or object doesn't
  match; anything in doubt (no manifest, a damaged object) is compiled.
  The manifest is a journal: a file is marked not valid before it
  compiles and listed when it's done, so a stopped build goes on from
  the finished files. The object a file had before it changed moves to
  `swrc_objcache/<fingerprint>.<object hash>.<ext>` (pruned to
  `SWRC_OBJ_CACHE_MB`, default 512; skipped when most files changed),
  so undoing a code patch takes the old objects back. Functions go in the
  file of the address granule they start in, so a patch changes only the
  files of the functions it touches. A file built lighter after a time
  limit keeps its lighter object while its fingerprint matches (listed in
  `swrc_light_files.txt`; delete its object to try again).
- `remove-build-files --game <folder> [--dry-run] [--all]` removes what only the
  build needed from the game's `recomp/` folders (and `programs/N/recomp/`):
  `*.c`, `*.h`, `*.obj`/`*.o` the manifest doesn't list (and half-written
  `swrc_*.tmp`), `*.rsp`, `*.lib`, `*.exp`, precompiled headers
  (`swrc_recomp::tidy`). The listed objects, the manifest and the cache stay
  for the next Prepare (`--all` removes them too). It keeps
  the module (`game.dll`/`game.so`, `game_late.*`), `swrc_image.bin`,
  `swrc_modules.json`, `swrc_hle.json`, `main.npdm` (what `run` reads),
  `swrc_symbols.txt` and `game.map` (crash reports), `recomp_report.json`
  (mods' code-patch state, Report a problem), `swrc_build_opt.txt` and
  `learned_functions.txt`. A folder without its module (a failed build)
  is left alone. Homeport's Prepare ends with it unless Troubleshooting
  tools > Keep build files is on. Since the objects stay, a second Prepare
  compiles only the files whose C changed.
- `run` loads the module into the runtime. Closing the window asks the
  game to exit and stops it after five seconds if it doesn't.

## The runtime

- **Memory:** a 64 GiB host reservation committed on demand, Horizon memory
  states for `svcQueryMemory`, heap, stack and alias regions. On Windows
  the reservation is write-watched, so CPU-written textures and geometry
  are refreshed exactly; elsewhere textures are compared by content and
  geometry is read in place.
- **Process and threads:** modules mapped as Horizon maps them, rtld
  entered first; each guest thread on a host thread; waits, mutex
  arbitration and condition variables block without the kernel lock; TLS
  slots and handles are reused (a game creating threads forever ran out).
- **System calls and IPC:** memory, handles, events, waits, ticks,
  `GetInfo`; HIPC with CMIF (domains) and TIPC. `--trace-svc`, `--trace`.
- **Services** (`services/`): `sm:`, `set`/`set:sys`, `time`, `fsp-srv`
  (SD card, save data as host folders, the RomFS image, the game's name
  and icons), `appletOE` (focus, the keyboard applet, docked/handheld
  messages), `apm`, `hid` (eight players, keyboard and mouse, controllers
  through gilrs), `vi` and the buffer queue, `nvdrv` (the GPU), `audout`
  (48 kHz stereo) and `audren`, `hwopus`, `pl:u` (the console's shared
  fonts), `lm`, `fatal`, `acc`, `nifm` (offline), `pctl`, `prepo`, `aoc`
  (no DLC), `friend`, `psm`, `erpt`, `csrng`, `ldn:u` and `bsd:u`/`bsd:s`
  (off, or local wireless play over the LAN: see below). Unknown services
  fail, or succeed as stubs with `--lenient` (Homeport passes it). A
  command that has to wait (a socket receive, an ldn scan) returns a
  `Reply::block`: its wait runs without the kernel lock, its finish with
  it, and other threads keep using the session meanwhile.
- **Local wireless play** (`net/`, `services/ldn.rs`, `services/bsd.rs`;
  off unless `[network] local_play = true`, `--local-play` or
  `SWRC_LDN=1`): the Switch's `ldn` network carried over the LAN with
  ldn_mitm's protocol (UDP and TCP port 11452; reimplemented from its
  description, after Project Dodo's design), so Homeport plays with other
  Homeport machines, consoles running ldn_mitm and emulators in that mode.
  Each machine keeps its LAN address; the game's sockets become host
  sockets; broadcasts go to each node by unicast; only private,
  link-local, CGNAT and loopback addresses are answered. Between Homeport
  peers a version hello leaves out a game on another update (other DLC is
  only logged). See docs/local-play.md.
- **GPU** (`nvn/`, `vk/`): NVN's command buffers are decoded (including
  the macro engine) and executed on Vulkan: render targets at any
  resolution scale, textures from guest memory (block-linear unswizzled
  in parallel), Maxwell shaders translated to SPIR-V by `swrc_xlate`
  (Ryujinx's translator; cached on disk and prepared ahead by `swrc
  shaders`), pipelines built on worker threads and kept in a driver cache,
  push descriptors, submissions every 300 draws, frames read back on the
  GPU and shown on the display's refresh cadence. FSR 1 upscales when the
  window is bigger than the picture. A software rasteriser (`raster.rs`,
  `SWRC_GPU=cpu`) remains for the homebrew tests.
- **Window and input** (`display.rs`, `devices.rs`, `menu_ui.rs`,
  `swkbd.rs`, `savepicker.rs`): the window, the F1 / − + menu drawn in the
  console's style, the software keyboard, Choose a save, the start-up
  hint, screenshots and diagnostics, settings in `input.toml`
  (`%APPDATA%\swrc`, `~/.config/swrc`).
- **Diagnostics:** a host crash in recompiled code is reported as the
  guest function, the address touched and the guest call stack (a vectored
  exception handler on Windows, signals on Linux); every log starts with
  the build id; `docs/debugging.md` has the switches.

## Tests

`cargo test` runs the unit tests (format parsers against synthetic
buffers, the recompiler's hand-assembled programs built with the host C
compiler and checked against a Rust reference, the runtime's services,
Homeport's save, sync and Steam logic) and, when devkitPro has built them,
the libnx homebrew programs in `tests/homebrew/*` end to end (pixel-exact
framebuffers, audio sample by sample, threads, RomFS, save data, deko3d
rendering through the software rasteriser). Build all of them with
`bash tools/build_homebrew.sh` (devkitPro: its MSYS2 on Windows,
`$DEVKITPRO` or `/opt/devkitpro` on Linux); `--check` says which are built.
One by hand:

```powershell
C:\msys64\usr\bin\bash.exe -lc "source /etc/profile.d/devkit-env.sh; make -C tests/homebrew/hello"
```

A test that can't run (program not built, no C compiler, no GPU) prints
`NOT RUN (...)` and still counts as passed in cargo's own numbers; with
`SWRC_REQUIRE_HOMEBREW=1` a missing program or compiler fails it instead
(`crates/swrc-runtime/src/not_run.rs`). Use `tools/gate.sh` to run the
whole test set: it takes such tests out of the passed count, lists them by
name, skips the tests that open network ports on Windows (`--net` runs
them in WSL) and writes one result file, `gate-result.txt`, to quote in
handovers.

What a PC compiles for a linked Deck is looked through first
(`swrc-recomp/src/source_check.rs`): code the recompiler emits must pass it.
After changing what is emitted or the runtime header (inline assembly and
pragmas above all), preprocess some converted files on Linux (`clang
-std=c11 -E -o x.i x.c`) and run `SWRC_CHECK_SOURCES=<folder with the .i
files> cargo test -p swrc-recomp real_files_pass`.

Nothing in the repository tests a retail game: that happens on a
developer's own dump, with `SWRC_PRESS` scripts, `SWRC_SHOT_EVERY`
screenshots and the checkpoints in the game's profile (`docs/process.md`).
