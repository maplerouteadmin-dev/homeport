# Bringing up a new game

How to take a game from a dump to "✅ Playable" in Homeport, in the order
that wasted the least time on the first game (Pokémon Shield, December
2026: about a week of work, most of it rendering and performance). Switch
games share one SDK, one GPU API (NVN) and one kernel, so most of what a
new game needs already exists; the work is finding what it does
differently and measuring.

Two rules that kept us honest:

- **Measure before changing anything.** Every performance or correctness
  step below starts with a number from a scripted, repeatable run. "Feels
  slower" was wrong twice today; the numbers never were.
- **General fix or game profile.** A Horizon or NVN behaviour the game
  relies on goes in the runtime, for every game. Anything about this
  game's own code (addresses, frame counts, jump tables, patches, quirks)
  goes in its profile, never in a general code path.

The game profile is `games/<title id>.toml` (see the roadmap: until it
lands, its fields live in `--config` for the recompiler, `SUPPORTED` in
`crates/swrc-gui/src/games.rs`, and the constants named below).

## 0. Before starting (an hour)

1. **The dump.** `.xci` from the cartridge or `.nsp` from the account,
   plus the update as its own `.nsp` if the game has one worth having.
   The console's `prod.keys`, and firmware installed in an emulator (for
   the fonts). Put nothing of this in the repository.
2. **A worklog section** in `docs/worklog.md`: `# <Game> (<title id>)`.
   Every finding goes there as it's made, with the measurement. It is the
   project's memory; today's review found three "already fixed" things
   only because the worklog said so.
3. **A profile stub**: title id, name, versions you have, and an empty
   checkpoint list. Don't add it to `SUPPORTED` yet: that shows it to every
   player (step 7). Picking the dump in Homeport lists it for you alone.
4. **A game folder** outside the repository for everything the pipeline
   writes (Homeport's games folder does this for you).

## 1. Triage (half a day): will it recompile at all?

```text
swrc info    --keys prod.keys --nsp game.xci
swrc extract --keys prod.keys --nsp game.xci [--update update.nsp] --out game
swrc recomp  --input game/exefs --out game/recomp
```

Read `game/recomp/recomp_report.json` before building anything:

| Field | Means | Shield |
|---|---|---|
| coverage | instructions translated / reachable | ~100% |
| unsupported encodings | instructions the lifter doesn't know (become traps) | a handful of SIMD, added as met |
| unresolved `br` | computed jumps without a jump table (crash when taken) | fixed per site with `[[jump_tables]]` in the config |
| imports | SDK symbols the modules import | expected |

More than a few hundred unsupported instructions, or a lifter that
rejects the module outright, means recompiler work before anything else;
budget it separately. Otherwise build:

```text
swrc build --recomp game/recomp        # clang-cl: ~8 min for a 1.2 GB module; MSVC ~25
```

## 2. First boot (a day): make it reach its first frame

Always run headless and scripted, so a run is a command you can repeat:

```text
swrc fonts --keys prod.keys --firmware <emulator firmware folder> --out game/fonts
SWRC_SHOT_EVERY=60 swrc run --lenient --module game/recomp/game.dll --romfs game/romfs.bin \
  --shared-fonts game/fonts --saves game/save --headless --mute --exit-after-frames 600 --log run.log
```

Read the log from the top. What you will see, in the order Shield showed
it, and what each means:

| Log line | Do |
|---|---|
| `sm: … NotRegistered` / `stubbed unknown command N` | The game opened a service or command we don't have. `--lenient` stubs it; if the game then misbehaves, implement it in `services/` (switchbrew has every command table). |
| `swrc_unimpl` trap, `host crash in recompiled code … in swrc_f_…` | An instruction or a lifter bug. The guest backtrace names the function; `SWRC_DIFF` compares native and interpreted execution of it. |
| `fatal:u` with a 4-digit code (e.g. 2162-0005) | The game's own assertion: look the code up (switchbrew error codes); it usually names the service it needed. |
| `no shared fonts` | Fonts missing: the game may crash at its first text (Shield did). |
| frames presented but `shots/` are black | Rendering: go to step 3 with the first frame that should show something. |

Exit by `--exit-after-frames` is a pass; a hang is found with
`SWRC_WAITLOG=1` (which wait never returns) or `SWRC_PROFILE=1`.

## 3. Rendering (two to three days): correct first, fast later

Work frame by frame with `SWRC_SHOT_EVERY` and `tools/contact_sheet.py`.
The problems a new game is likely to show, with the switch that
diagnoses each and what it was last time:

| Symptom | Diagnose | Last time it was |
|---|---|---|
| Upside-down scene or transition | `SWRC_FLIP_Y=1`, `SWRC_FLIPFRONT=1` | NVN copy mirror flags |
| 2D fine, 3D missing or streaks | `SWRC_NO_MIRROR=1` | stale GPU copies of geometry (Linux: no write tracking) |
| Textures wrong or late | `SWRC_DUMP_TEXTURES=N`, `SWRC_DRAWLOG=N` | a format not mapped; font glyphs missed by sampling |
| Letters missing from text | compare `SWRC_FP_FULL` | the font texture compared by sample |
| Black on AMD, fine on NVIDIA | `SWRC_DEPTH32=1` on NVIDIA | 24-bit depth unsupported |
| Small picture in a corner | `SWRC_SIZELOG=1` | the window's crop (handheld) not applied |
| Grey blobs, wrong shadows | `SWRC_NODEPTH=1`, `SWRC_SKIP=key` | a pipeline key missing its render targets |
| A draw crashes the driver | `SWRC_SYNC_GPU=1` to find the draw | a shader the translator mishandled: `tools/xlate/patches` |

Rules: the first real scene must match the console (compare with an
emulator screenshot of the same frame if you have one); never add a
game-specific branch to the renderer, find the NVN behaviour behind it.

## 4. Playable (two days): the checkpoints

Write the game's **checkpoints** into its profile first: the scenes a
"Playable" claim must have passed. For an RPG: the opening cutscene, name
entry (the keyboard applet), the first town, the first menu, saving and
reloading, the first battle or action scene, a cutscene with video or
audio sync, two hours of free play. Then drive them:

- `SWRC_PRESS` scripts reach each checkpoint without a controller; keep
  the script for each in the profile, they become the regression runs.
- The keyboard applet, save data (`fsp-srv` commit: the picture and time
  come free), controller layouts and prompt icons (`prompts.rs` finds the
  icons by hash: add the game's hashes to the profile).
- **Soak test**: two hours unattended, `SWRC_UNPACED=1 --exit-after-frames 216000`,
  watching RAM in the title bar. Shield's leak (recorded command lists)
  and crash (TLS slots) only appeared here.
- Continuing a save past the opening: the title's frame numbers
  (`AUTO_CONTINUE_AT` today) go in the profile.

## 5. Performance (two days): numbers, then the known wins

Benchmark with fixed settings and a scripted walk:

```text
SWRC_SETTINGS=bench.toml SWRC_FRAMETIMES=1 SWRC_PRESS="A:300-900/60" swrc run … --exit-after-frames 2100 --log bench.log
```

Targets: median 33.3 ms, p95 under 34.5, worst under 50 outside loading;
`SWRC_UNPACED=1` shows headroom (Shield: 78 fps walking on a 5600X).
`SWRC_SLOWFRAMES=1` names what each slow frame spent; `SWRC_PROFILE=1`
names the guest functions. Apply in this order, measuring each:

1. Build with clang-cl (free: +40%).
2. Warm caches: `swrc shaders`, `pipelines.list`, the driver cache.
3. Whatever `SWRC_SLOWFRAMES` says is the runtime's share: pool imports
   (chunking), pipeline creation (worker threads), draw recording
   (push descriptors, chunked submits), present (its own thread).
4. If the game's own code is the limit, stop: that's real 60 fps work
   (see the worklog's Stage 4), not bring-up.

Never leave work on the window thread: sampling the system there cost
1 frame in 20 today.

## 6. The Steam Deck (a day)

`tools/build_linux.sh` in the distrobox container, then the same scripted
runs over SSH. Differences to expect: no page write tracking (geometry
read in place, textures compared whole), 32-bit depth, a signal handler
for crashes, 1280x800 and the handheld crop, and about half the CPU
headroom, so `SWRC_SLOWFRAMES` again. Draw preparation is the Deck's long
pole; 0.67x resolution is the relief valve.

## 7. Homeport (half a day)

- The profile is complete: checkpoints, scripts, quirks, icon hashes,
  status. Add it to `SUPPORTED`: every player then sees it, grey with
  setup steps until they prepare their own copy.
- Prepare the game from Homeport itself once, end to end, as a player
  would (a clean games folder), on both platforms.
- The compatibility table in the README: version, status, what was tested.
- `CHANGELOG.md` under Unreleased; the worklog's section closed with the
  final numbers.

## 8. Release

`docs/releasing.md`. A game is not "Playable" until a build a player can
download has passed its checkpoints.

## Time

Shield, the first game: ~7 days, with the toolchain itself being built.
A second game with no new SDK surprises should be 3 to 4 days: triage ½,
boot 1, rendering 1, playable 1, performance ½, Deck ½, Homeport ½. Anything
in the recompiler (unsupported instructions, a new lifter case) is on top
and should be scoped separately when the report shows it.
