# Handoff: Pokémon Shield "talking to characters does nothing"

Written by the diagnosing session for whoever continues (read all of it before
running anything; it saves repeating two days of experiments).

## The bug

Standing next to a character (Hop's mum in her kitchen, Leon in his yard, the
three starter Pokémon on the court) and pressing A does **nothing visible**: no
text box, the character does not turn to face the player. This blocks the
story at "choose your partner" (so the first battle has never been tested).

What **does** work, which bounds the problem:

| Interaction | Works? |
|---|---|
| Walking, collision with furniture, doors, map transitions | yes |
| Checking a map object with A (TV: "It's the television that Mum uses..."; bag pickup) | yes |
| Scripted cutscenes with NPC dialogue (Hop, Leon, Rose) | yes |
| Menus (X menu, save, map), keyboard applet | yes |
| Talking to an NPC or field Pokémon with A | **no** |

So: message windows, scripts, input and animation all work. What fails is
specifically the **player-initiated interaction with a FieldObject**
(character or Pokémon), as opposed to a static map object.

## Ruled out (do not redo)

- **CPU translation.** `tools/fuzz_lift.py` ran every distinct instruction
  word of `main.elf` through the translated C and the Unicorn reference on
  random states: 154k integer, 59k SIMD/FP, 6.5k load/store + atomics, 3.3k
  conditional branches. Only NaN payload bits differ. Four FP bugs were found
  and fixed (FRECPE/FRSQRTE estimates, FRECPS/FRSQRTS inf*0, FMAX/FMIN ±0 and
  NaN order, FMAXNM/FMINNM). The game was rebuilt with the fixes: no change.
  Caveat: the fuzzer runs with FPCR = 0 and the translator ignores FPCR
  (rounding mode / flush-to-zero are never applied). See hypothesis 3.
- **The game's libm.** `SWRC_MATHTEST` called the game's own atan2f, sinf,
  cosf, tanf, asinf, acosf, atanf, expf, logf, powf, fmodf, hypotf, sqrtf,
  floorf, ceilf, roundf 20 000 times each and compared with the host: all exact.
- **Asynchronous GPU / frames in flight.** `SWRC_SYNC_GPU=1` and
  `SWRC_FRAMES_AHEAD=1`: no change. `SWRC_NO_MIRROR=1`: no change.
- **Controller setup.** `SWRC_HANDHELD_ONLY=1` (only the handheld npad written)
  gave the same result. (Worth one re-check that the character still *walks*
  in that mode; if it does, this is closed.)
- **Button timing.** 1-frame taps, 6-frame holds, taps every 4 frames: same.
- **File I/O and IPC.** With `--trace`, the A press causes **no** IPC and no
  file reads. The one failing fs call in every run (`IFileSystem (domain
  object 5): cmd 7 -> 0x202`) is GetEntryType on a save-data path that does
  not exist yet (the backup save); a console returns the same.
- **A new thread or a stuck one.** `--trace-svc` and `SWRC_SAMPLE=1` across the
  press: no thread is created by the press, every persistent thread's stack
  looks the same before and after. The 5 condvar-waiting threads (t53..t57)
  are a job-worker pool; t58 waits on a timer event, t5a-t5c on events, t65
  spins in game code (a polling thread).
- **Unimplemented instructions.** Only 3 real ones remain in the module
  (FRINTM.2D at 0xbbb7f28 in NVN driver code, two data words); hitting one
  would stop the game, and it does not.

## What the press actually does (facts from the guest profiler)

`SWRC_GUEST_PROFILE=1` samples every guest thread's frame-pointer chain each
millisecond and writes `profile_guest.txt` ("window thread address count",
window = 30 presented frames). Diffing a run with the press (A at frame 1200,
save next to Hop's mum) against one without, over frames 1200-1500:

- Press-only code runs on **the main thread** (profile thread 0 = t52) and on
  **two job workers** (profile threads 1 and 2 = t53, t54) and on profile
  thread 12. Each only for a few samples: the talk attempt is a short burst,
  not a retry loop.
- Press-only game functions (addresses are guest, stripped, no symbols):
  main thread `0x8638540`, `0x8479960`, `0x85bc9f0`, `0x859eec0`;
  workers `0x8615290`, `0x860d420`, `0x8618450`, `0x859eec0`, `0x85da7d0`,
  `0x8068050`, `0x8ed4c50`; thread 12 `0x83d2770`, `0x83cf000`, `0x83c9f60`,
  `0x836c1e0`. None of them call a symbolised SDK function within 3 direct
  call levels (everything goes through vtables), so the static call graph
  is a dead end.

Reading: the game **does** detect the press and dispatches work (probably a
"find the thing in front of the player" query) to the job system, then
decides there is nothing to talk to (or the talk event starts and ends at
once). The decision happens in game code on the main thread.

## Hypotheses, in the order to test them (cheapest first)

1. **Job completion / scheduling semantics.** The talk check is dispatched to
   the workers; if the main thread reads the result before the job has run
   (relying on Horizon's priority scheduling, e.g. a single
   `svcSleepThread(0)` yield that on a 3-core console lets a worker finish),
   it sees "no target". Tests:
   - Make yields real sleeps: in `threads.rs` svc 0x0B, for `ns <= 0` sleep
     ~200 µs instead of `yield_now()` (env switch). Also try 2 ms.
   - Legacy wakeups: an env switch that makes every `WakeFlag::wake` also
     `notify_all` the kernel condvar (the targeted-wakeup change, commit
     2fce5d2, was never bisected against this bug).
   - Thread priorities are ignored by the runtime; a switch that gives the
     job-worker threads (created with higher nice values) a Windows priority
     boost, or that pins main + workers, is a cheap experiment.
2. **PhysX simulation not stepping.** The game embeds PhysX (NpCloth,
   ScScene, trigger interactions). FieldObject "talk zones" may be PhysX
   trigger shapes whose overlap callbacks only arrive from `fetchResults`
   after a simulation step on the dispatcher threads, while map-object checks
   (TV) use the game's own grid. Visual test, no code: in Leon's yard
   (`save_hop` → walk back; or `save_yard_snapshot`), capture frames 30
   apart and check whether Leon's **cape** (cloth) moves. Static cloth =
   PhysX simulation dead; then look at what its dispatcher threads wait on
   (SWRC_SAMPLE shows t5a-t5c in WaitEvent).
3. **FPCR ignored.** The game writes FPCR at `0xbac0cd0` (restoring FP state)
   and in `__fesetround` (`0xbc49bbc`, never called directly). Log
   `cpu.fpcr` in `host_svc` whenever it changes; if it is ever non-zero (FZ,
   DN or a rounding mode), the translator must honour it (`c->fpcr` is
   stored but never read by generated code; see `swrc_runtime.h`).
4. **Handle values.** Commit 2fce5d2 changed handles to
   `(linear << 15) | slot`, recycling slots. If the game ever uses handle
   values as indices or compares them, that could matter; an env switch
   restoring the old monotonic `0x1001+` scheme is a 10-line test.
5. **Dual npad double press.** Both the full-key and the handheld npad get
   the same buttons each frame. If the talk code counts A edges on both, a
   press could be seen twice (open, then immediately close). The
   `SWRC_HANDHELD_ONLY` run says no, but confirm walking worked in that run.

If none of these moves it, the decisive method is **printf debugging inside
the game** (section below): find where the main-thread press-only function
`0x8638540` (7 callers, 3 callees) branches away from the path the TV check
takes, by logging register values at those branches.

## How to iterate quickly

Everything runs from `target/release/out`. Game module: `recomp/game.dll`;
generated C in `recomp/swrc_funcs_*.c` (the function `swrc_f_<addr>` is in
the file that `grep -l "void swrc_f_<addr>(" recomp/swrc_funcs_*.c` names).

- **Rebuild the runtime** (10 s): `cargo build --release -p swrc-cli` from the
  repo root. The game module does not need rebuilding for runtime changes.
- **Rebuild the game module** after changing generated C or
  `swrc_runtime.h`: `cmd //c "start /belownormal /b /wait ..\swrc.exe build --recomp recomp"`.
  Only changed C files recompile (one file ≈ 1-4 min; a header change
  rebuilds all 304 files ≈ 25 min). `swrc.exe recomp --input exefs --out recomp`
  regenerates the C (needed after lifter changes; ~1 min).
- **Saves** (copy one to a fresh dir per run; the game writes to it):
  - `save_mom_snapshot`: in Hop's kitchen, standing next to Hop's mum, facing
    her. The talk repro: after loading (`A:200-900/60` gets through the
    title to "Continue"), press A around frame 1200.
  - `save_hop`: outside Hop's house (west of it is Route 1 → Wedgehurst → the
    Leon cutscene → starters in the yard).
  - `save_yard_snapshot`: Leon's yard with the starters (talk also fails).
  - `save_t`: player's living room at the start (the TV check works here:
    walk to the TV, face up, press A).
  - `save_door`: player's hallway next to the front door.
- **Scripted input**: `SWRC_PRESS="A:200-900/60;A:1200-1206/1"` (button:from-to/period,
  directions also move the stick). `SWRC_UNPACED=1` runs uncapped (~75 fps
  indoors), `SWRC_SHOT_EVERY=N` saves `shots/frame_N.bmp`,
  `tools/contact_sheet.py shots out.png` tiles them.
- **Live control**: `SWRC_PRESS_LIVE=live.txt` re-reads `live.txt` whenever it
  changes (frames relative to when it was read) and writes `live.bmp` /
  `live_frame.txt` every 15 frames; a line `TRACE` in it turns IPC/SVC
  tracing on. The scratch script used was: write the script to live.txt, wait
  for live_frame.txt to advance, convert live.bmp. A typical talk test is
  `LEFT:0-3;A:15-21;A:60-66` (face, press, press).
- **Observability**: `--trace` (IPC), `--trace-svc` (every syscall with thread
  id), `SWRC_SAMPLE=secs` (all thread stacks with SDK symbol names, from
  `recomp/swrc_symbols.txt`; note nearest-symbol attribution, so game code
  shows up as the preceding SDK symbol, e.g. "nn::time::operator=="),
  `SWRC_GUEST_PROFILE=1` (see above), `SWRC_WATCH=addr[,len]` (+
  `SWRC_WATCH_AT=<ipc text>` to arm it, `SWRC_WATCH_READS`): data watchpoint
  with guest backtrace, `SWRC_IPC_BT`, `SWRC_IPC_DUMP`, `SWRC_DRAWLOG=frame`,
  `SWRC_OPLOG=frame`, `SWRC_SKIP=shaderkey,…`, `SWRC_PROFILE=1` +
  `tools/symbolize.py` (host profiler).
- **Printf debugging inside the game, without an ABI change**: generated code
  can call `swrc_brk(c, imm, pc)` (the BRK host callback). Make the host brk
  handler (`host.rs` → `crate::svc` brk path) treat `imm` in 0xF000..=0xFFFF
  as a trace point: print thread id, imm, x0-x7 and continue instead of
  stopping. Then insert `swrc_brk(c, 0xF001, 0x8638540ull);` lines into the
  chosen function in its `swrc_funcs_N.c` and rebuild (incremental, minutes).
  Compare the register values on the NPC path and the TV path.

## Side issue worth fixing (not the bug)

The game retries its online services forever: every ~15 frames it opens
`bsd:u`, `ldn:u` and `ssl`, the ssl stub answers command 5
(SetInterfaceVersion) with nothing, and the attempt spawns 4 short threads
that wait on an event and exit (`--trace-svc` shows batches t61..ta9, ~80
threads in 1300 frames). Returning a proper "network unavailable"
(nifm/bsd/ssl) would stop the churn. It happens with and without the press,
so it is not the cause, but it costs CPU and makes traces noisy.

## Definition of done

Pressing A next to Hop's mum opens her dialogue; pressing A on a starter in
Leon's yard opens the "choose this Pokémon?" prompt; the first battle with
Hop plays. Commit with the fix, and remove or keep (behind env switches) any
experiment code.

## Update (30 Nov, later): it is character collision, not the talk script

- In the player's house (save_t, where the TV text works) the player walks
  straight *through* the Munchlax on the rug (run from `save_t` live:
  walk left along the corridor north of the couch, down, left; the Munchlax
  sits on the blue rug). Walls, furniture and the TV block fine. NPC talk
  uses the same character colliders, so the talk bug is one symptom of
  "character-vs-character collision never registers".
- The A press does reach the game: a message 0xe is broadcast to the scene
  components in both houses; in the kitchen no component answers because the
  interaction probe found no target.
- Call-trace diffs are misleading when filtered by thread: jobs hop between
  the three core threads (52/53/54) and the core-0 worker 58.
- Threads (SWRC_THREADLOG=1): main 52 core 0, workers 53 core 1 / 54 core 2,
  55 and 58 core 0, 56 core 2, 57 core 1, all priority 44; loaders 59/5b/5c/5d
  priority 43 core 0; Y-Comm threads priority 52/38 come and go.
- New: SWRC_CORES=1 emulates Horizon's one-thread-per-core strict-priority
  scheduling (crates/swrc-runtime/src/sched.rs; preemption polls reuse the
  function-entry trace flag; a holder that never blocks has the core taken
  after 20 ms / 500 ms). The game runs at full speed with it, but the talk
  test still fails, so scheduling is not the cause (the first steal fires
  during loading: main held core 0 for 500 ms).
- Lifter coverage: every distinct SIMD/int/ldst/branch/atomic word of
  main.elf passes the Unicorn fuzz; the 3 "unimplemented" words are data
  plus one FRINT variant in nn (never called). Unresolved jump tables fall
  back to a lookup that is fatal, not silent.
- Next candidates: function-level differential execution against Unicorn
  (run a whole recompiled function and the Unicorn copy on the same memory
  snapshot, compare registers/writes) over the functions that run while the
  player pushes against the Munchlax; or find the character collider
  registration (what the NPC placement loader does when the model is ready).
