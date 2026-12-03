# Animal Crossing: New Horizons (01006F8002326000): bring-up notes

Prepared before our own dump is in hand, from **Project Dodo**
(https://github.com/Nycolazs/ProjectDodo, MIT; read at commit d614b8d,
1 December 2026), an independent static recompilation of this game that
already plays it. It is a reference: we take its findings and, where
useful, its MIT code with credit; its tmouh SpeedFix patches (CC BY-NC
4.0) are not taken. Everything here is to be confirmed on our own dump and
recorded in `docs/worklog.md` as we go (`docs/process.md`).

## The game

| | |
|---|---|
| Program id | `01006F8002326000`; update `01006F8002326800` |
| Versions they know (main build id, NSO header 0x40) | 1.0.0 `7FC1BAFF976AECA414520CB89F4616CB`; 2.0.7 `0948E48778171EE6D5D7A65813ED5FCC`; 3.0.2 `FCD2BB238ABE99E925B4E452DF1F41F1`; 3.0.3 `FF1D1C05670DB6021C85B624A710B963` |
| Version to target | **3.0.3** (or 3.0.2): their fixes are most complete there. Base 1.0.0 is SDK 9.3.1; the 3.0.x update is SDK 20.5. Dump the update from the console as its own `.nsp`. |
| Modules (3.0.2) | `main` 75 MiB (Havok, NEX, Pia, NintendoWare, iWnn IME, libcurl), `sdk` (nnSdk + NVN 20.5), **`subsdk0` = `nn::movie`** (the opening movie) |
| Size | main: 178k functions, 4,190 jump tables, 16.4M instructions (Shield's is far smaller: expect a long recompile and build) |
| RomFS | 10.5 GB, 103k files; zstd (`.zs`) and Yaz0 (`.szs`) |
| Engine | Nintendo EPD's "Park" on sead + agl + gsys (Splatoon 2's stack) |

## What their bring-up needed, against ours

Each is a likely step for us; "have" means our runtime already does it
(to be confirmed by the first boot).

**Recompiler**
- SDK 20 instructions: `sqshl`/`sqrshl`/`uqshl` (immediate and register),
  `sqabs`, `sqneg`, `saddlv`, `sli`, `sri`, `pmull` on bytes, `tbx`,
  `bfc`, `umnegl`/`smnegl`, `csdb` and MTE `stg` as no-ops. Our
  `recomp_report.json` will list which of these we lack.
- **Shared tails**: functions sharing a tail share its jump tables, and a
  table can point before a later entry. They promote such targets to
  entries. Watch for this in our unresolved-`br` count.
- A `setjmp` defined inside the `sdk` module (called through its own PLT),
  used by the SDK's libjpeg/libpng for photos.
- **DT_RELR** relocations (SDK 20): without them pointers lack their base.
  Our `image.rs` mentions RELR: check it handles the full table.
- `DT_INIT` read from `.dynamic` (no longer at +0x30 in SDK 20).

**Kernel and services**
- `svcGetInfo` 24 to 28 (firmware 18+, alias region extra size).
- `CancelSynchronization` before a wait must stay pending (we have this:
  added for Shield).
- `IApplicationFunctions` 210 (the event `nn::oe::GetOperationMode` waits
  on; without it, an endless loop).
- `nn::time` from the host clock with the local time zone: **the island's
  day and season follow the PC's clock**, so this must be right. Their
  error without it: "The system is set to a date outside the supported
  range."
- Device save data: `MountDeviceSaveData`, `Get/ExtendDeviceSaveDataSize`,
  `Commit`, `RenameDirectory`, `CleanDirectoryRecursively`. ACNH saves to
  **device** save data, not user save data: our Choose a save and sync
  must cover it.
- `nn::bcat` (empty delivery storage), `nn::friends` offline (null list
  pointer read on arrival otherwise), `nn::ngc` (profanity filter: an empty
  filter; before 3.0.2 it mounts the NgWord archive), `nn::nfp` (amiibo: no
  reader), `nn::pl` shared fonts, `aoc` (DLC).
- Audio: the AudioRenderer offsets and the DeviceSink command id changed
  in SDK 20; `AudioOut` mixed into the renderer's output (the movie's sound).

**GPU**
- `nvnCommandBufferCopyBufferToTexture` and `CopyTextureToBuffer` (the
  movie's NV12 planes; the passport photo read back by the game).
- The NVN format table found by content, not at an SDK-16 offset.
- NVN API version: ask the game's driver (2.0.7 wants 53.313, 3.0.2 55.x).
- SDK 20 compute shaders have **no NVN header** (code starts straight
  away, program start 0): our `swrc shaders` must accept both.
- Shader containers: Yaz0 → SARC → FSHA/BAHS → BNSH, VFXB holding GRSN/GRSC
  archives, zstd → SARC → BNSH for layouts. Our extractor must read Yaz0,
  zstd and these. About 6,200 distinct shader blocks.
- **Clear-on-bind** (the biggest rendering find): the engine clears a
  render target on every bind; on the console a GPU-kept bit stops the
  repeat. Without handling: a black screen (HDR target wiped) and walls
  drawn over characters (depth pre-pass wiped). Their fix keeps the first
  depth clear per target per frame and drops the colour clears from the
  bind helper, decided at replay time per frame. Addresses per version
  in their `games/acnh/game.cpp`.
- Ultrawide needs camera and UI hooks; 16:9 first.

**Game-specific**
- The engine's memory budget table (cSys etc.) runs out of cSys before the
  title because host threads don't run in the console's order: they move
  64 MiB from cOthers to cSys (per-version table, `game.cpp`).
- A Havok worker can wake while the Phive singleton is half built (crash
  1 run in 12 while the Nook Inc. scene loads): a guard hook at
  `main+6d659c` (3.0.2/3.0.3).
- The opening movie: `nn::movie`'s decoder is Android stagefright over
  the console's NVDEC. They replace its constructor and decode VP9 with
  libvpx (audio stays in the SDK's software Vorbis). We need a decoder
  for this: libvpx, or skipping the movie at first.
- The game has **its own software keyboard** (not the system applet) and
  reads `nn::hid` USB keyboard state for typing (3.0.x).
- Touch/mouse: the game supports touch in some UI; they add mouse clicks
  through hooks. Not needed for controller play.
- 60 fps: logic is per frame (no central delta). Only a large community
  patch fixes it; we stay at 30, as with Shield.

## Tools that map onto ours

| Theirs | Ours |
|---|---|
| `NX_INPUT=frame:Button` | `SWRC_PRESS` |
| `NX_DUMP_FRAMES=N` | `SWRC_SHOT_EVERY=N` |
| `NX_TRACE_DRAWS` | `SWRC_DRAWLOG` |
| `NX_PRESENT_INTERVAL` | `SWRC_PRESENT_INTERVAL` |
| `NX_FAST_UNTIL=<frame>` (60 fps through the intro for scripted tests) | not yet: worth adding, the intro is ~6 minutes |
| `NX_TIME_OFFSET` (time travel) | not yet |
| Hook lists per build id (`games/acnh/versions.txt`, `hooks-*.txt`) | the game profile on our roadmap: same idea |

## Our plan, in process order

1. Dump the cartridge (base 1.0.0) and the 3.0.3 update; check the build
   ids above with `swrc info`.
2. Triage: recompile, read the report for the SDK 20 instructions,
   shared-tail jump tables and RELR.
3. First boot to the title: services above, time zone, device save data,
   the budget table.
4. Rendering: expect clear-on-bind first. Then the movie (skip it until
   we have a decoder).
5. Checkpoints: the intro (registration, keyboard), the flight, arrival
   on the island, the tent, the first night (the first save happens only
   when sleeping), reloading.

## Confirmed on our own dump (1.0.0, 2 December 2026)

What Project Dodo's notes predicted and what we found:

| Predicted | Found |
|---|---|
| Memory budget table (cSys +64 MiB) | Same table and values on our 1.0.0; applied (quirks.rs). |
| NVN API version per SDK | 1.0.0 wants 53 with minor >= 312. |
| NgWord archive at boot (before 3.0.2) | Yes: NgWord2 (0x823), now served from the user's firmware. |
| Clear-on-bind | Yes; handled generally (conditional clears once per target per frame). |
| 3D colour grading table | Rendered slice by slice: needed 3D render targets. |
| Opening movie (nn::movie) | Their route: movie::Decoder taken over, VP9 by libvpx, Vorbis in software. Ours the same (crates/swrc-runtime/src/movie.rs, a port of their hle_movie.cpp): the whole 65 s movie with its sound (2 December). |
| setjmp in the SDK (libjpeg) | Yes: needed after the character creator; handled in the recompiler. |

Not in their notes, found here (all general fixes, see docs/worklog.md):
command memory usage, integer SetViewport, the upper-left origin, GPU-order
uniform updates, the touch screen lifo, the audio renderer's effect states
and Aux buffers, and ADPCM voice mixing (FMOD streams music through renderer
voices on this version; its effects through Aux).
