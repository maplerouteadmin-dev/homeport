# Worklog (Pokémon Shield, the first game)

What was done and measured, in order, with the findings. The plan is
`docs/roadmap.md`. Stage names are the original plan's; "Done (date)" entries
are the record.

Each stage starts once the one before it is solid. A stage is done when its
checks pass on the user's own dump and saves.

## Done

- NPC talking: it worked all along; Xbox pads were mapped by position, so
  Xbox B was Switch A. Fixed by controller layouts (below).
- Controller layouts (Xbox labels or Nintendo positions, auto by pad) and
  per-button remapping in F1.
- Upside-down area and battle transitions: NVN copy mirror flags.
- Title bar: fps, frame time (average and worst), CPU, GPU, VRAM, RAM.

## Stage 1: Playable and stable

- First battle (Hop): battle rendering, move effects, UI, music. Check the
  battle intro is the right way up.
- Character collision: confirm whether the player really walks through
  characters (seen in one test) or that was the same mix-up.
- In-game saving from the menu and reloading it.
- Soak test: two hours of play without a crash, leak or slowdown (watch RAM
  and VRAM in the title bar). Found and fixed (1 Dec): recorded command
  lists were never freed, ~1 MB a frame (+2 GB a minute). After the fix a
  30-minute walk at 1440p stays at ~6.9 GB. Then a crash at frame ~31,500
  every time: Y-Comm brings up sockets, ssl and local wireless every few
  seconds and tears them down (with ldn off), creating threads each time;
  TLS slots (2048) were never reused, so CreateThread failed and the title
  aborted destroying the half-made thread. Fixed: slots of exited threads
  with closed handles are reused (and CloseHandle frees handle slots).
  40,000 frames uncapped: no crash. Two hours of game time (216,000
  frames, walking, uncapped): no crash, memory settles at ~6.75 GB.
- Wild Area and the first gym: open terrain, weather, many Pokémon.

## Stage 2: Smooth at 30

- Steady frame pacing: worst frame time within a few ms of 33.3 ms outside
  loading screens. Measured 30 Nov (SWRC_FRAMETIMES, outdoors, warm
  caches): 99% of frames within 0.5 ms of 33.3; one ~73 ms hitch per few
  thousand frames.
- First-time hitches (SWRC_SLOWFRAMES names the cause per slow frame):
  - Done: persistent Vulkan pipeline cache (shader_cache/pipelines.vkcache).
  - Done: pool imports cost a fixed ~25 ms each in the driver whatever
    their size (a 4 KB pool as much as 48 MB), and the game uses thousands
    of pools. Guest memory is now imported in aligned chunks of up to
    64 MB around the pools: a walk that did 27 in-frame imports does 6,
    and the walking hitches (70-100 ms) are gone. Worst frame outdoors
    after loading: ~36 ms. About 640 MB of guest memory stays pinned.
  - Background import (SWRC_PREIMPORT=1) stays off: pinning stalls the
    title's threads, so it slowed loading.
- Headroom (1 Dec, Postwick, headless unpaced): standing 44 fps, walking
  ~32 fps. Done since 30 Nov: push descriptors, submitting every 300 draws,
  memoized draw state (GPU thread 28 -> 15 ms a frame), indirect-call
  cache, vsync pacing (DwmFlush), parallel texture deswizzle. While
  walking the GPU thread is no longer the limit (SWRC_NODRAW walks at 34):
  the title's own code is. A once-a-second spike (~47 ms frames) is the
  title's periodic main-thread logic (SWRC_PROFILE_PHASE), not ours.
  - Tried, no gain: guest registers in C locals (SWRC_RECOMP_LOCALS; module
    2.2x larger), __restrict on c/m; slowing the hottest guest function
    (0x801f980, a spatial query on worker threads) changed nothing, so it
    is not on the frame's critical path.
  - Done (1 Dec): the module is built with clang-cl when LLVM is installed
    (SWRC_CC=cl for MSVC). Same walk, same positions: walking 40 -> 55 fps,
    standing 53 -> 56; the build takes 8 min instead of 25 and links in 1 s
    (lld-link). The MSVC build is kept in out/recomp_msvc.
  - Tried with clang, no gain: -march=x86-64-v3, PGO (a walk profile).
  - Done (1 Dec): with clang the GPU queue thread became the limit
    (SWRC_NODRAW walks at 79). Frame conversion moved to a present thread,
    SWRC_* checks cached per call site, mapping checks no longer linear in
    the number of mappings, read-back buffers reused: standing 57 -> 73 fps,
    walking 56 -> ~63 (unpaced).
  - Done (1 Dec): commands executed by kind, fast hash maps on the GPU
    thread: standing 80 fps, walking ~73 (unpaced). Paced at 30 in
    Postwick, the Slumbering Weald and the Hop cutscene: 0-1 frames over
    34.5 ms per 300 (the user's session on 30 Nov: 66-163).
  - Done (1 Dec): first-use hitches at area loads. Shader translations
    preloaded, pipelines rebuilt at start from shader_cache/pipelines.list,
    guest memory imported in 1 GiB chunks while the title loads, upload
    staging reused. Weald load worst frame 231 -> 64 ms.
  - Done (1 Dec): descriptors without per-binding allocations: standing
    ~91 fps, walking ~78 unpaced; walking is the title's own limit again
    (~79 with SWRC_NODRAW).
  - Done (1 Dec): window shows frames on the pacing cadence (180 Hz: shown
    gaps 22-39 ms -> 32.4-34.2); new shaders translated in the background
    (draws skipped until ready; empty cache worst frame 6.3 s -> 0.42 s).
  - Done (1 Dec): new pipelines compiled on worker threads (empty cache
    worst frame 0.42 -> 0.21 s, that one the start-up import); images
    placed in shared 64 MiB blocks (Postwick load 194 -> ~130 ms, Weald
    load 64 -> 51 ms).
  - Next: first texture uploads at area loads (~70 ms for 621 in Postwick,
    unswizzling on the GPU thread): batch them across threads. Check the
    battle start with the warm list (no repro headless yet).
- Faster loading: profile the loader threads (SWRC_PROFILE) and the romfs
  reads.
- CPU hot spots: profile the guest code and the runtime per frame.
  - Done: trivial NVN procs skip the global kernel lock (43 -> 57.5 fps
    uncapped in the house).
  - Done: NVN command recording also skips the kernel lock (57 -> 64 fps
    uncapped in the house; 43 at the start of the day).
  - Then: guest mutex contention (wait_for_ownership, 10-13% on two
    threads) is the game's own; check that our arbitration wakes the
    right waiter promptly.

## Stage 3: F1 menu

Tabs instead of the single Controllers panel:

- Controllers (today's panel).
- Done (1 Dec): Performance: a graph of the last 240 frames as shown (green, yellow, red against 33.3 ms), fps, 1% low, worst, and the CPU/GPU/memory figures. Per-thread CPU and GPU time per frame still to add.
- Graphics: done: resolution scale, anisotropic filtering. Frame-rate target and VSync wait for 60 fps (Stage 4); upscaler later.
- Debug: the SWRC_* switches, screenshot, call trace and logs on a key.

## Stage 4: PC features

- Done (1 Dec): internal resolution, F1 > Graphics > Resolution: 720p
  (0.67x), 1080p, 1440p (1.33x), 4K (2x), 6K (3x); SWRC_SCALE overrides.
  Render targets are remade at the scale when first bound (and copies of
  scaled images with them); viewports, scissors, clears and copies convert
  guest pixels; transfers to and from guest memory go through a guest-sized
  shadow image; presented frames are read at the scaled size. Shaders get
  Ryujinx's support-buffer render scales (fragment coordinates, texel
  fetches). Checked in Postwick, the menus and the Slumbering Weald fog.
- Upscaling: FSR 1 or NVIDIA Image Scaling first (no motion vectors needed);
  DLSS or FSR 2+ only if the title's motion and depth data can be supplied.
- Higher frame rate with real frames (no frame generation). Findings
  (30 Nov): the game advances a fixed step per frame, so presenting faster
  (SWRC_PRESENT_INTERVAL=1) or telling it interval 1 (SWRC_FORCE_INTERVAL=1)
  runs it at double speed: walking into Hop's door took the same 44 frames
  either way. Uncapped, the house scene peaks near 40 fps (23 ms/frame).
  Steps:
  1. CPU headroom first: profile a frame and cut the runtime's share
     (draw recording, submits, write polls) until 60+ is possible.
  2. Find the game's frame step (what each system advances per frame) and
     make it the real elapsed time; patch the recompiled code where it is
     a constant. Check animations, physics, timers and cutscenes for
     anything still counting frames.
  3. Then raise the cap: 60, 120, uncapped.
  Findings (1 Dec): CPU headroom is there (walking ~78 fps uncapped). The
  step is not a stored 1/30: the code's only 1/30 and 1/60 constants are
  not read where expected, and of the 12 writable addresses holding 1/30
  while walking (SWRC_SCAN), none changes the walking distance per frame
  when set to 1/60 (SWRC_POKE; one crashes). Next: look for 2 (vsyncs per
  frame) or 30 as integers, and at what the main loop reads before
  advancing (svcGetSystemTick, the vsync event).
  More (1 Dec): integers advancing 2 per frame exist (also uncapped, so
  frame-locked, not timed), but setting any of the 547 module-data words
  holding 2 to 1 does not change them, and watching them (SWRC_WATCH with
  SWRC_WATCH_FRAME) leads to table-index and cache code, not a clock. The
  vsync event we give is always signalled, so the title does not count it.
  Further (1 Dec): clocks advancing 1/30 a frame (16 of them, animation
  times) and the player's position (-19.89 units a frame running) were
  found with SWRC_DELTA_MOVE; their writers are copies (memcpy, field
  copies, clock swaps), the arithmetic is folded into large host functions.
  A float frame rate (30.0, 0x9f270bc, through the pointer at 0xa4a5de0) is
  used by one subsystem; setting it to 60 does not change movement.
  Emulator guides offer only "uncap and run at 200%" for this title (no
  60 fps patch exists, unlike BDSP and Scarlet/Violet), consistent with
  frame-locked logic in many systems. Real 60 fps needs per-system patches
  (movement, animation, camera, effects, UI); parked until the rest is done.
  Checked (1 Dec): setting all 11 stored 1/30 values to 1/60 together
  (SWRC_POKE from frame 900, SWRC_DELTA_SCAN at 1030) leaves the 24
  animation clocks at +1/30 a frame and walking at -19.89 a frame: no
  stored value is the step. Options: (a) patch each system's step in the
  recompiled code (weeks; artifacts until every system is found); (b)
  render-side interpolation as N64 recomps do (RT64): the game still ticks
  at 30, and an extra real frame is drawn between two ticks with each
  draw's matrices interpolated (matched draw by draw). Smooth everywhere,
  one frame of added latency, UI and effects need exclusions.
- Done (1 Dec): ultrawide and 16:10 keep the picture's shape with bars
  (F1 > Graphics > Screen shape). A wider view (Hor+) needs per-game
  camera patches.
- Done (1 Dec): FSR 1 (EASU + RCAS) when the window is bigger than the
  picture (F1 > Graphics > Upscaling).
- Done (1 Dec): F1 > Performance shows CPU per thread; F1 > Debug saves a
  screenshot or a diagnostics report.
- Done (1 Dec): Console mode docked/handheld (F1 > Graphics, SWRC_HANDHELD).
  Shield renders 1280x720 3D either way.
- Parked (1 Dec): Smooth 60 (interpolated frames), see docs/smooth60 (not
  committed).
- Done (1 Dec): keyboard bindings in F1 (Controllers > Keyboard & mouse > Enter): every Switch button and both sticks' directions, rebind with Enter, Backspace for the default; mouse sensitivity.
- Done (1 Dec): button prompts in the controller's style. The title's
  prompt icons (button_icon_A_00 ... in its layout archives, 42x42 BC5,
  identical in all 3709 archives) are recognised by hash at upload and
  redrawn for the controller button the Switch button is mapped to: Xbox
  letters, bumpers, Menu/View; PlayStation shapes, L1/R1, Options/Create.
  F1 > controller > Button prompts: Auto (by the pad's name), Switch, Xbox,
  PlayStation. Controllers default to "Standard": bottom confirms, right
  goes back, top opens the menu (Xbox and PlayStation conventions; Nintendo
  pads keep Switch positions); Xbox labels and Nintendo positions stay
  options. Colours stay the title's (its UI
  shader colours the icons); coloured glyphs would need a shader change.

## Stage 4b: Steam Deck

- Done (1 Dec, compile-checked for x86_64-unknown-linux-gnu; not yet run
  on Linux): the runtime, CLI and Homeport build for Linux. Linux paths
  added for crash reports (signal handler), CPU/memory and per-thread
  figures (/proc), the shader translator (self-contained `swrc_xlate`),
  emulator folders (XDG, Flatpak, EmuDeck, /run/media) and the updater
  (executable bits). `tools/build_linux.sh` and docs/steam-deck.md.
- Done: Add to Steam (Homeport): writes a non-Steam shortcut to every
  account's shortcuts.vdf (backed up first) for Game Mode/Big Picture.
- Done: Handheld mode (console mode; Shield renders 720p either way) and
  16:10 (bars or stretch).
- Done (2 December): Animal Crossing built and run on the Deck (game.so
  compiled in the container). The C glue's recursive lock (the font
  engine's) needed _GNU_SOURCE for glibc's PTHREAD_MUTEX_RECURSIVE: every
  game prepared on Linux failed to build without it.
- Open: run it on a Deck; measure: the title's code takes ~12 ms a frame
  on a Ryzen 5600X, and the Deck's 4-core CPU may be near the 33 ms budget.
- Open: Steam artwork (the game's icon from its control NCA), and a log
  file when launched from Steam.

## Stage 4c: Game updates and DLC

- Done (1 Dec, not yet tried on a real update dump): `swrc extract
  --update`, `swrc_formats::bktr`. Players dump their installed update as its own NSP (nxdumptool, from
  their own console). Homeport then takes "base + update": the update's
  ExeFS replaces the base one (it is complete), and its RomFS is the base
  RomFS patched through the update's BKTR tables (indirect storage and
  AES-CTR-Ex sections). The recompile runs on the updated code, so each
  update means a new conversion (and new pipeline/shader caches).
- Set aside (1 Dec) until a game with DLC is being worked on: `--dlc`
  (each DLC's RomFS as dlc/<content id>.bin, listed by aoc:u, served by
  fsp-srv OpenDataStorageByDataId) and Homeport's DLC picker. Commit
  7bfc3f3 has the code; aoc:u now reports no DLC.
- Done (1 Dec): Homeport's Update picker, found automatically by the title
  ID in the file name (DLC files are kept out of the game list);
  extraction refuses an update given as the game.

## Stage 5: Release

- Done (1 Dec): settings file (paths only), crash reports
  (crash_reports/ and a card in Homeport), Homeport self-update from a
  release feed (tools/release_feed.py; set HOMEPORT_UPDATE_FEED when
  building a release), Advanced/Details renamed, the name field removed
  (the in-game keyboard asks).
- Left: a release feed and host (needs a place to publish); shader cache
  warm-up is already automatic (pipelines.list).

# Animal Crossing: New Horizons (01006F8002326000)

Bring-up on 1.0.0 (cartridge, main build id 7FC1BAFF976AECA414520CB89F4616CB,
NintendoSDK 9.3.1), 1-2 December 2026, following docs/process.md, with
Project Dodo's notes as a guide (docs/games/acnh.md).

## Triage

- 197,362 functions, 13.2 M instructions, 99.99% translated; 8 real SIMD gaps,
  21,934 unresolved `br` (Shield: 20,334). Build: 342 files, 1.1 GB of C.
- Three files (dozens of 10,000-line functions each) took over 25 minutes
  at /O2 and 80 s at /O1: the build now falls back to /O1 after 5 minutes.
- Jump tables bounded by `ccmp` and by a compare with a `tbz` before its
  branch: 13 more resolved, two of them reached at start.

## First boot to the opening (all runtime fixes, for every game)

In order of discovery; each was a stop or a hang:

1. IApplicationFunctions 130/140/210 returned no event (wait on handle 0).
2. NVN API version: we said 55.15; SDK 9 games want 53 (>= 312) and skip
   their graphics set-up otherwise. Now chosen from the SDK version string.
3. Memory budget table: +64 MiB to cSys (Project Dodo's per-build table),
   applied by quirks.rs, checked against the bytes it replaces.
4. NgWord2 system data (0100000000000823) from the user's firmware:
   `swrc fonts` extracts NgWord, NgWord2 and the time zone archive.
5. nfp:user / nfc:user: an interface with no reader (was a null object).
6. Audio renderer: voices progress (played samples, consumed buffers);
   effects report 3 used / 4 removable; Aux send/return buffers each frame.
   FMOD disables an Aux effect at start and waited for it to be removable.
7. HID touch screen lifo: always has samples (an unfilled state was read
   and its garbage count walked off the stack).

## Rendering (black screen to the Nook Inc. desk)

1. Command buffers reported 0 bytes of command memory used; the engine
   drops lists that used nothing, so ~100 draws a frame were recorded and
   never called. Usage is now tracked like real memory (MemUse).
2. SetViewport takes integers: every draw had a 0x0 viewport.
3. Clear-on-bind: clears under SetRenderEnableConditional apply once per
   target per frame (replay order).
4. UpdateUniformBuffer: vkCmdUpdateBuffer into imported guest memory, in
   GPU order.
5. 3D textures as Vulkan 3D images (2D-array compatible): the 8x8x8 colour
   grading table is rendered slice by slice and sampled as 3D. Its NVN
   layer size is the whole texture (an 8x size crashed the game).
6. Upper-left window origin (this game; Shield is lower-left): the
   viewport is flipped so images keep NVN's memory layout. Culling and
   odd-length render-to-texture chains were inverted.

## To the island (2 December, early morning)

1. setjmp/longjmp: the JPEG decoder (nn::image, libjpeg) longjmps on
   errors. The recompiler marks setjmp return sites (by symbol, or a PLT
   stub whose slot holds setjmp) as labels, and calls in those functions
   resume there when an unwind aims at one; a `br` to the link register
   that is no function entry unwinds as `ret` does. acc IProfile now serves
   a profile picture (256x256 JPEG, an original plain avatar).
2. Jump tables bounded by a compare on a sibling copy of the index (the
   movie's video mixer, 0xbbabde8).
3. The opening movie: nvhost-nvdec/-vic/-nvjpg channels (map, syncpoints,
   submit with fences reached at once) and mm:u (clock requests). The
   movie plays through with no picture (Skip shown), the plane lands.
4. Reached: the Dodo Airlines dock, the plaza, the orientation with Tom
   Nook, Timmy, Tommy and the two villagers; walking around the island.

Measured on the island (plaza, 120 frames): ~2,000-3,850 draws a frame,
submits 15-22 ms a frame, 25-30 fps (dips with the most on screen). Per
draw (SWRC_OPPROF, Nook desk): prepare 0.65 us, resources 1.9 us, set-up
0.3 us, Vulkan recording 6.8 us. Next for frame time: the recording path
(texture lookups, guest-buffer imports, samplers, the per-draw upload of
constant banks c1/c2, descriptor writes), then caching per-draw resources
across identical state. The game calls ~2,800 command lists a frame,
nearly one per draw. Memory: 4.2 GB on the island (above the 3.5 GB
soak target).

Smoothness on the island (2 December, afternoon; plaza view, ~1,950 draws a
frame, measured over 1,800 frames per run):
- Emulated core scheduling made frames of 50-130 ms: off again, the font
  engine serialized instead (recompiler, emit.rs SERIALIZED); 10 runs
  through the old crash point since, none crashed.
- ~20 render targets a frame were made again when the game reused their
  memory for another texture: parked and taken back. Unpaced the island
  went from 35-39 to 45-51 fps; replay ~20 -> ~16 ms a frame.
- Remaining hitches (45-300 ms) come from the game's threads, not the
  replay (its share stays ~17 ms in those frames). They vary from run to
  run, and each run makes a different random island: of 10 runs, 4 had
  no frame over 34.5 ms. Tried without effect: host thread priorities from
  the guest's (A/B, 5 runs each), parking off. Not tried: per-frame guest
  sampling (SWRC_PROFILE stalls the game at start; to fix).
- **The stalls found (2 December, afternoon):** the audio renderer. Its
  ADPCM decoder restarted from the start of the buffer whenever the same
  sample was asked again (a voice at a lower rate than the output asks
  each sample twice): O(position) per output sample. Deep into a long
  music buffer one tick took 100+ ms under the engine lock, and the game's
  RequestUpdate (holding the kernel lock) waited behind it, stalling every
  thread. Found with SWRC_SLOWFRAMES's new per-frame lines (each thread's
  blocked time; the longest kernel-locked call: "ipc IAudioRenderer"
  30-175 ms). Fixed: the last sample is reused, coefficients read once per
  voice. Four island runs since: 0 frames over 34.5 ms in 7,200.
- Also: c1, c2 and the support buffer are shared allocations uploaded once
  per submission slot (recording 4.0 -> 3.3 us a draw); a guard on the
  geometry mirror's page index; SWRC_SEED=<n> (the same random numbers
  every run).
- Tried and reverted: sharing identical constant uploads and skipping
  identical descriptor pushes (consecutive draws rarely match: slower).

Colour: the picture lacked display gamma (dark, over-saturated; a sunset
deep red with black faces). The game renders its RGBA8 window textures
through an RGBA8_SRGB view (SetRenderTargets' view: flag 4, format in the
low 16 bits of +8), so the console sRGB-encodes the final write; we
ignored the view's format. Found by measuring the cream UI bubble against
a real screenshot ((255,241,195) against (255,249,230): exactly the sRGB
decode of it), then ruling out the grading (its 3D table matches the
game's curve; the grading list has no gamma step). Now (255,249,227).
Shield's views restate its formats: unchanged.

Seasons: the snow beside red autumn trees on 2 December is right (the
northern hemisphere's winter ground starts on 26 November).

Pocket icons were blank: the item icons are ASTC 4x4 sRGB (NVN 0x87,
128x128 and 96x96, found with the live DRAWLOG), and desktop GPUs have no
ASTC, so the image was refused. An ASTC texture the GPU cannot sample is
now an RGBA8 image, its blocks decoded on the CPU at upload (vk/astc.rs: a
port of Project Dodo's MIT decoder, written from the Khronos spec; HDR
blocks decode magenta). The port matches Dodo's C++ decoder byte for byte
on 2.8 million random blocks, all 14 block sizes (187,781 valid
encodings). GPU copies and readbacks skip these images (their memory is
no longer the guest's block layout). Shield unchanged. Not yet seen live:
the pockets open only after the orientation, and that needs the day-one
play.

## Sound

- DSP-ADPCM and PCM16 voices decoded and mixed (six ADPCM music/ambience
  streams, FMOD's PCM16 mix): tonal, sensible levels. Voices go through
  their sub-mix volume matrices and splitter destinations to the final mix,
  each channel by its own route (channel c: destinations c, c + n, ...).
- Layouts read from this game's data (they were one field off and sent the
  music to the right): mix matrix at +0x24, destination mix +0x924 and
  splitter +0x928; "unused" is 0x7FFFFFFF in mixes; a splitter info is
  0x1C bytes plus 4 per destination id; a destination is magic, id, 24
  volumes at +8, mix at +0x68. The music is now centred.
- Left lean, fixed (2 December): FMOD hooks every one of its mixes with an
  Aux effect (mixes 9, 1, 2, 4, 5, 8, 3 and the final mix): the renderer
  sends the mix's buffers to FMOD and FMOD's processed return replaces
  them (that is where it pans). We sent silence and added the voices
  straight to the output, so a mono sound sitting on buffer 0 of its mix
  (before FMOD spreads it) played left only, and loud. The engine now runs
  the console's graph (Ryujinx's CommandGenerator): voices into their
  mixes' buffers; sub-mixes farthest from the final mix first, each
  running its Aux effects (real samples sent, the return replacing the
  output buffers, silence when none came back) and then adding into its
  destinations (matrix, or splitter: destination d takes buffer d % n);
  the final mix's effects and volume; the sink's channels folded to
  stereo. Paced intro-to-island capture: left and right within 2% all the
  way (were 35-45% right of left, with a left-only burst near clipping).
  Shield balanced and unchanged in level. SWRC_AUDIO_ONLY=voices passes
  Aux effects through (FMOD's processing left out).
- --capture-audio wrote only the first output opened (ACNH opens audout
  for two seconds, then plays through the renderer): it now writes the
  output that played the most.

## The intro: name, birthday, style, the character creator

1. Command lists: the runtime dropped a recorded list after 300 frames
   unused. This game records lists once and calls them much later: 124k
   calls to dropped lists by the creator, which drew a body with no head,
   face, arms or hands. A handle now lives until its command memory is
   added to a command buffer again (NVN's own rule); a count cap stays as
   a safety net. Shield unchanged.
2. Compute: a program bound for compute alone is parsed as compute. The
   game's one compute program has an instruction at 0x30 that decodes as a
   vertex header; it was translated as a vertex shader and every dispatch
   skipped (no compute shader was ever cached).
3. Counter 16 (TIMESTAMP_TOP) reads the time (it read 0).
4. A crash after the birthday (2 runs in 6): nn::fontll's engines (one per
   index, no lock: SetFont, set_cmap, set_scale) used from two threads at
   once, one reading a font the other had reset. On the console those
   threads share a core. Emulated core scheduling (SWRC_CORES, written for
   Shield) is on for this game (quirks.rs): no crash since, 30 fps kept.
   SWRC_NO_CORES=1 turns it off.
5. Our test runs start with an empty shader cache (it is per working
   folder): first draws with a shader still translating are skipped. Point
   SWRC_SHADER_CACHE at the game's cache for runs that compare pictures.

## The opening movie (2 December, evening)

The movie (Movie/OpeningMovie.webm: VP9 1080p, Vorbis, 65 s) now plays
whole, picture and sound, on every run (3 of 3 after the last fix; it had
played with no picture). Pieces, all general:

1. Guest calls from the host: a handler kind (`hle::GuestCall`) that runs
   without the kernel lock and can call the title's own functions
   (`call`), allocate guest memory (`alloc`, a host range at
   0x4_A000_0000) and find symbols (swrc_symbols.txt).
2. `hle_try` in the recompiler: listed functions start with
   `if (swrc_hle_try(...)) return;` and keep their body; the runtime
   handles the call or declines. The host table gained the hook; modules
   built before it still load (their 80-byte table).
3. movie::Decoder (crates/swrc-runtime/src/movie.rs, a port of Project
   Dodo's hle_movie.cpp, MIT): the constructor is tried; VP8/VP9 and
   Vorbis objects get a vtable of host functions, other codecs (Shield's)
   keep the SDK's. VP9 by libvpx 1.15.2 (vendored decoder subset,
   third_party/libvpx, built by crates/swrc-vpx with cc on Windows and
   Linux), Vorbis by lewton.
4. audout: the title takes one released buffer per call and waits on the
   buffer event for the next; we signalled once per batch, so 31 of 32
   buffers sat unread and the movie's sound (then its picture) stalled.
   The event is signalled again while released buffers wait.
5. svcWaitSynchronization's order is the kernel's: a signalled object,
   then a zero timeout, then a pending CancelSynchronization (a poll took
   the cancel meant for the next wait). From Project Dodo's notes.
6. The guest is told its stack region is 2 GiB (below TLS_BASE), not 4:
   the SDK places thread stacks at random in it, and in about half the
   runs one landed on the decoder's input buffers (0x4_A000_0000); the
   title got an empty buffer, its read failed (-ENOMEM) and it ended the
   movie after one frame.

Found with two read-only subagents (Fable) working through Android's
stagefright source and our call traces, and SWRC_OBSERVE (logs chosen
`hle_try` functions' arguments and results). Shield checked after each
change.

## State (2 December, 03:30)

- Boots to the Nook Inc. desk at a steady 30 fps; Timmy and Tommy talk;
  the game's own name-entry keyboard works with the controller.
- Shield checked after each rendering change: its opening is unchanged.

## Steam Deck headroom (3 December)

- The GPU worker on the island walk: about 24.5 ms of the 33 ms frame
  (was 26.8). Guest-buffer copies (uniforms, vertices, indices) are kept
  until a write touches their own pages (per-page write counts), instead
  of being thrown away by every write (~7,500 a frame, mostly NVN HLE
  output); 6.5 MB copied a frame instead of 15. The region map is shared
  rather than cloned per submit; descriptor lists are reused.
- A frame-pointer build (`target-fp`, `perf --call-graph fp`) gives real
  call stacks on the Deck: Vulkan recording ~55% of the worker, descriptors
  ~23%, texture views ~10%. No single large cost left.
- Animal Crossing is in Steam on the Deck (Homeport's Add to Steam), with
  a copy of the PC save; it loads the island at 30 fps.

## Updates and DLC (3 December)

- `--update` and `--dlc` repeat: the newest update is applied (by its
  CNMT version), the others skipped; every add-on content NCA in each DLC
  file is written to `dlc/<id>.bin`, duplicates skipped. aoc:u counts and
  lists them; fsp-srv OpenDataStorageByDataId serves them.
- Homeport keeps one "Updates and DLC" list and recognises each file by
  its ticket name or `.cnmt.xml` `<Id>` (no keys needed), then its name.
- Fixed: tickets' signature type is little-endian, and a ticket is only
  0x2C0 bytes (the parser wanted 0x2C0 after the signature); an update's
  RomFS describes the patched image, so it isn't bounded by its section.
- Pokémon Shield 1.3.2 with The Isle of Armor and The Crown Tundra: the
  update's RomFS (12.1 GB, 50,494 files) patches cleanly. Shield's DLC
  files hold only a 612-byte RomFS each; the content is in the update.

## Animal Crossing 3.0.3 start-up and missed switches (3 December)

- 3.0.3 (SDK 20.5) stopped four times before its first frame: svcGetInfo
  28; ISelfController 44 (no layer, a null window); our NVNsampler marker
  at 0x58 (the engine keeps counters after a 0x50-byte sampler: found with
  SWRC_WATCH and the new SWRC_NVNCALLS); then a 221-way switch the
  analysis missed (0xb88d390: eight instructions between the add and br).
- That last one was not special. Counting unresolved `br`s that still
  look like a switch (an add fed by a scaled narrow load): 296 in 3.0.3,
  65 in Shield 1.0.0, 43 in Shield 1.3.2, 14 in Animal Crossing 1.0.0.
  Each stops the game the first time it is taken (learned_functions.txt
  then adds one case per run). Causes and fixes (jumptable.rs):
  the add and load searched further back (16 and 20 instructions); an
  unrelated 64-bit load no longer taken for the entry load (most of
  Shield's); a bit-field index (ubfx) bounds the table; a table with no
  bounds check is read while its entries point into the function; a
  table address set after the jump is found. Now 8, 2, 3 and 1; a wrong
  guess is safe (the switch's default is still the run-time lookup).
- `recomp_report.json` lists them (`suspect_jump_tables`) and `swrc
  recomp` prints the count, so a missed pattern shows when a game is
  prepared.
- cargo fmt and clippy had drifted in local commits (CI runs both, and
  nothing had been pushed for 19 commits): clean again.
- Next in 3.0.3: the sampler *builder* is 0x40 bytes (ours ran to 0x4C
  and the border colour landed on the caller's saved frame pointer: the
  layout is repacked, small values a byte each); then vector instructions
  the lifter lacks, by use: SLI (6,713), SQRDMULH/SQDMULH by element (70),
  SRI (20), FRINTN/FRINTM vector (12), FMAXNMV, SADDLP/UADALP, FACGE.
- On Linux, clang 18 crashed in its instruction scheduler on two of
  3.0.3's largest functions: a file whose compiler crashes is built again
  without that pass, then without optimisation.

## Checks and reports (3 December)

- `swrc extract` checks the RomFS hash tree (IVFC: every level, then each
  64 KiB block of the image as it is copied) for the base game, a patched
  update (through the BKTR reader) and each DLC, and fails on the first
  block that differs. Shield 1.3.2's 12.1 GB patched image and both DLC
  match: the update is applied byte-exact.
- Report a problem: Game > Report a problem here writes
  `problem_reports/<time>/` (screenshot, diagnostics, a copy of the save)
  and a `[report]` line in the log; Homeport's Report a problem (or
  `swrc-gui --report FOLDER [--text ...] [--no-save]`) packs report.txt,
  the last log, crash reports, the marked moments, the converter's
  summary and meta.json into `reports/*.zip` (stored zip written by
  report.rs; home folder cut from paths). HOMEPORT_REPORT_URL at build
  time gives the window a page to open. SWRC_REPORT_AFTER tests it.

## Two-hour soak (4 December)

Animal Crossing 3.0.3, paced, headless, on the island with Tom Nook's
tent in view: 216,000 frames (two hours at 30 fps) without a crash,
stall or warning. Working set 4396 MB at the start, 4528 MB at the end
(+132 MB, growing ever slower: +18 MB over the last 50 minutes). Slow
windows: the boot (frames 1-1560, 3-7 fps), the island load
(6961-8521, 6-28 fps) and a dozen single 120-frame windows at 10-16 fps
through the run, most while a build ran on the same PC.

# The Legend of Zelda: Link's Awakening (01006BB00C6F0000)

Bring-up on 1.0.0 + update 1.1.0 (account dump, base NSP and the update
as its own NSP), started 4 December 2026, following docs/process.md.

## Triage

- Dump: base NSP (6.3 GB, no title key: standard crypto) plus update 1.1.0
  (v131072) as its own NSP; `swrc extract` applied the update and checked
  every RomFS block against the dump's hashes (3,836 files, 5.8 GB).
- Modules: rtld, main (30 MB), subsdk0 (9.7 MB), subsdk1 (7.4 MB), sdk
  (13.6 MB). 206,177 functions, 14.1 M instructions, 99.99% translated:
  2 SIMD scalar gaps, 892 unallocated/reserved encodings (data in text),
  17,797 unresolved `br`, 3 suspect jump tables (0x9e42c80, 0x9fd3920,
  0xadf7da8). Recomp 69 s; 587 C files, 2.6 GB.
- Build: `cargo build` of the recompiled module on A:\builds\swrc-la (the
  main target was held by the Animal Crossing soak). First boot, headless:
  30 fps from frame 1, 22 draws a frame, no unimplemented calls; the
  opening movie's audio played but the picture stayed black, and after
  the movie the title sat on its last frame.

## The opening movie

Three findings, each one fix in the runtime (nn::movie is ours, HLE):

- **Output format 3 is "blit into the title's NVN texture".** The title
  asks GetOutputBufferFormat for format 3 (hardware); the SDK's
  `NnCodecConsumer::acquireBuffer` then reads the 8-byte `movie::Buffer`
  payload as the address of one of the title's own NVNtexture objects and
  blits the decoded picture into it (`SfNvnUtil::GetNativeHandleFromTexture`,
  `SfNvnUtil::Blit`), fencing the Buffer's NVNsync. Our decoder had copied
  NV12 bytes into the buffer (format 4, Animal Crossing's way): the title's
  texture never changed, so the movie was black. Now GetOutputBuffer on
  such a buffer converts the picture to the texture's format (RGBA or
  BGRA, BT.601), packs it into the texture's tiled guest memory, re-uploads
  it (`nvn::write_texture_rows`) and marks the sync fenced to the last
  queued job. The media-data trace (SWRC_MOVIE_TRACE dumps the Configure
  keys through a MediaData visitor) showed 1920x1080 VP9 at 59 fps, 118.9 s,
  with 6-channel 48 kHz Vorbis.
- **Input buffers must come back at playback pace.** The title's player
  runs three threads: one waits on the decoder's events (WaitAny) and, on
  "input free", acquires the index, pushes it on a free list and posts a
  message to a feeder thread; the video and audio feeders pop an index,
  demux a packet, send it, and post messages to each other (and to
  themselves) while free indexes remain. Our decoder decoded a packet on
  SendInputBufferForDecode and signalled "input free" at once, so every
  send bred two messages and consumed one; nn::os message queues block
  when full, and after ~45 s both the event thread and the video feeder
  sat in SendMessageQueue on the same full queue (SWRC_STACKS_AT, new,
  printed every guest thread's stack; SWRC_WAITLOG misses threads that
  never return from their wait). A hardware decoder holds an input until
  it has consumed it, so now a sent input stays held while its frame is
  queued and comes back when the frame is taken (audio: acquired; video:
  shown by GetOutputBuffer), which keeps at most 8 packets in flight.
- **A 6-channel audout.** The movie's sound goes through nn::audio's
  AudioOut, opened for 6 channels (the request's u16, under 0xCAFE), with
  11,520-byte buffers: 960 frames of 5.1. Our audout always answered 2
  channels and played the data as stereo: a third of the speed (and the
  video, chosen by the wall clock, raced 3x ahead). audout now accepts 6
  and folds each buffer to stereo on append (centre and surrounds at
  -3 dB, LFE dropped).

With the three: picture and sound in step through the whole movie at 30
fps headless (video and audio both at 110 s after 110 s).

## The title screen (4 December)

After the movie the title (logo over the clouds, a looping 34-second
clip with the opening's last shot replayed for a couple of seconds
between loops) took no button. Found in order:

- **The title disconnected every npad twice a second.** Its controller
  manager (main 0x8019d80) polls nine slots a frame; input on the
  Handheld slot while the style set lacks Handheld means "the player
  picked the console up" (SwapNpadAssignment, DisconnectNpad x9). We
  wrote player 1's sample to the Handheld entry even when docked; now
  that entry stays disconnected unless the runtime is in handheld mode
  (`graphics::handheld()`), as a docked console's does.
- **The press did arrive.** A read watchpoint on npad 0 (SWRC_WATCH now
  takes `hid+OFF`, a hex length and SWRC_WATCH_GUEST=1 to skip the
  runtime's own writes, and prints the bytes after each access) showed
  the game reading the JoyDual lifo (style 5 = FullKey|JoyDual: its poll
  picks JoyDual first), and a watch on its pad object's button word saw
  our A land there. A call trace of the press frames (SWRC_CALLTRACE)
  found nothing the game did with it: the title was not listening.
- **The vsync event was permanently signalled.** The trace was 7.4 M
  lines by frame 3600, 1.9 M of them one thread looping WaitSystemEvent
  on the display's vsync event (vi GetDisplayVsyncEvent, which we handed
  out as a sticky event) and SignalLightEvent: the game forwards each
  vertical blank to its frame loop, and got 530 a frame. vi's vsync
  events are now real events, signalled 60 times a second by a clock
  thread that also wakes blocked guest threads (host::wake on the
  kernel condvar, now a static so host threads can reach it). With it
  the game runs its own 60 Hz loop (it had settled for 30 fps against
  the dead event); headless on this PC that comes out at 45 fps, with the
  movie, which the game steps one frame per game frame, slowed to match.
- **The title wants L+R.** With a live vsync event the title reaches
  its prompt, and the prompt is "Press L+R" (the docked controller
  choice), so A alone was never going to open it. L and R together at
  frame 6000 open file select (the logo shows from about frame 5900 at
  this pace). An hour of that search went into a build older than the
  sources: the boot script now checks the binary against them first.

## Into the game (4 December)

File select, New Game, the name box (the built-in keyboard applet
answers "Player" headless; DOWN then A on the OK button), and Link wakes
in Marin's house with her dialogue. The game asks for a present interval
of 1 and holds it: 60.0 fps headless on this PC in the house (frame times
median 16.67 ms, p95 17.0, none over 34.5 ms), 37-45 fps while the title
movie decodes (VP9 1080p on eight threads beside the game). A boot that
ran while the base game compiled on every core stalled at its first frame
(every guest thread waiting, 120 s): the stall watchdog's limit, not a
hang; keep builds and runs apart.

Driven live from there (SWRC_PRESS_LIVE, a step at a time against
live.bmp): Tarin's shield, out into Mabe Village, two houses, the menu
(items, map), the south gate, the beach by the banana house, Game Over
to the octoroks and Retry; the autosave continues in the village from
file select. 60.0 fps throughout on this PC headless. Not reached: the
sword (the octoroks won twice). To look at: pale square patches drift
over the picture after a transition (the house interior, the beach),
likely a particle or fade texture decoded wrong.

**The Deck's movie crawled: the decode held the feeder.** On the Steam
Deck the title movie played at under half speed (audio 1200 frames by
game frame 2800, against 900 on the PC), the game then held L+R through
it and disconnected and reconnected the controllers for thousands of
frames. A timestamped SWRC_MOVIE_TRACE showed where the time went: the
1080p VP9 decode ran inside SendInputBufferForDecode, on the title's
own feeder thread, and that thread also feeds the audio decoder and
audout. A picture took 10-50 ms on the Deck's CPU beside the game
(5 ms on the PC), so audio fell behind, the movie is clocked by its
audio, and the video (paced by the wall clock) ran ahead and waited.
Video now decodes on its own thread (movie.rs `Worker`): SendInput
queues the compressed frame and returns, the first picture is waited
for, Flush drops the queue by generation. The Deck plays the movie in
time (audio 1200 at game frame 700), the game runs 27-33 fps while it
decodes (the game's own frames, not the movie's) and 60.0 fps paced in
Marin's house (GPU waits 5-6 ms per frame). The old "gentle
backpressure" sleep in SendInput only applies to audio now; video is
bounded by its held inputs.

**The pale squares were the tiled light lists, bound swapped.** The
patches in Madam MeowMeow's house were in the HDR scene before any
post-processing, and skipping the sprites, the fullscreen overlay and
the refraction quads (SWRC_SKIP) left them; the shadow map and the
house's reflection cube map (every face and level, dumped with the
texture dump extended to layers) were clean. At full size they are
crisp, screen-aligned 64-pixel tiles, and the room's fragment shaders
read two storage buffers by a tile index: a count per tile and sixteen
light indices per tile, built by a compute shader dispatched 30x17
(one group per tile). The shaders reach those buffers through c0
descriptors at 0x510 and 0x520; the runtime knew only the vertex
stage's table at 0x110 (the campfire's flame) and fell back to the
translator's discovery order, which gave the count buffer the light
list and the list buffer the counts: tiles with a stray index lit up.
The driver constants hold a table of sixteen descriptors per graphics
stage, in pipeline order (vertex 0x110 ... fragment 0x510), and
`stage_buffer` now looks a shader's up in its own stage's table. The
candles light the room now. Found on the way and fixed too: a texture
copy or clear through a view that picks a mip level or a layer ignored
it (copies between the levels of one texture all hit level 0).

**Shield stopped at start-up: an old build met new controller events.**
Pokémon Shield (its module built 1 December) stopped right after
opening audren: "jump to 0x8ea70d0, which has no recompiled function".
A bisect of the runtime (git bisect, a minute a build, booting a copy
of the main save) found 3 December's party-play change: hid now
signals each npad's style-set update event when a controller connects
and when the game acquires the event, as a console does. Silencing
both for controller 1 brought the old behaviour back. The event makes
Shield refresh its controllers, and for the Handheld id that runs a
six-way switch (0x8ea7074) its 1 December build listed as a suspect
switch and never resolved; today's recompiler resolves it, and a
rebuilt module boots too. But a game that works should not change
because another game needed something: the events are now kept quiet
for Sword and Shield (quirks.rs, `input::quiet_style_events`), so
their modules run as they did, on every machine, without a rebuild.
Shield's 1 December module is back in place on the PC and the Deck
(the rebuilt one is kept in `recomp_rebuilt_dec4`). Before a shared
runtime change is committed or deployed, the games that already work
(Animal Crossing and Shield) now boot from copies of their saves on
the new build, with screenshots, on the PC and on the Deck.

**Link's Awakening's job workers raced.** Two long village wanders
crashed (frames 7560 and 48000) on a null read in a worker thread
(0x90d0f20, called from the job runner at 0x93c62b0). Codex traced
it: a job is reset (vtable slot 0x10 clears it and swaps its vtable)
while another worker still runs it (slot 0x38). On the console those
workers share a core and never overlap. With emulated core scheduling
the first 60000 frames ran clean at a steady 60 fps, so it is on for
Link's Awakening (quirks.rs; SWRC_NO_CORES=1 turns it off) — but it only
makes the crash rarer: two full-length wanders still crashed the same way
(frames 107000 and 122000). Codex found why cores don't close it: a core
whose holder ignores preemption for 20 ms is handed on while the old
holder keeps running (sched.rs), so threads of one core can still
overlap. The job queue itself (93c5c80 submits, 93c62b0 runs) has no
"already running" guard. A kernel change tried on the way (svcWaitForAddress
type 1's decrement made atomic) didn't help and was taken out again: the
queue uses its own spinlocks and a mutex/condition-variable event, not the
address arbiter. Still open: who resets a job while a worker runs it.

**Who's playing? and Choose a save got their own controls.** In the game
window before a game starts: Add a profile asks for the name (the
runtime's own keyboard, so a controller types it), Y renames a profile
or a save, X deletes one after asking (a profile is hidden, so sync
doesn't bring it back; a save's files move to save_backups/ and its id
is recorded as removed, as Homeport's Choose a save does), and B in
Choose a save goes back to Who's playing?. Each profile sees only its own
saves (and those nobody still shown plays); in Animal Crossing "Move in
to another island" lists the others'. `swrc-gui --add-to-steam --folder
<game>` adds a game other than the last one prepared.

**Animal Crossing's movie ran at 15 fps on a Steam Deck.** The game
waited ~56 ms a frame in nvnSyncWait; the GPU queue thread was the one
busy (94% of a core): perf put 70% of it in Surface::pack/unpack and 10%
in format_info. The movie's picture reaches its textures through a texel
write, which unpacked and repacked the whole texture one texel at a time
(block dims looked up per texel). Both now copy GOB runs of 16 bytes
(the upload path's unpack_rows); tests check they match the per-texel
versions byte for byte. 30 fps, submits ~7 ms.

**Garbled interiors on the Deck (an Opus subagent's review).** Linux has
no page write tracking by default, so a texture loaded where a same-shaped
one was cached is found only by its periodic check (every 64 submissions
for a long-unchanged one, a 4 MB slice at a time). nvnTextureInitialize
now queues the address; the GPU thread checks that image in full at its
next use. And a new image's first layout transition was recorded inside
an open render pass, which Vulkan forbids (RADV sets up DCC/HTILE there);
the pass ends first now, the dummy texture's too. Black flashes: not yet
found (a missing barrier before uploads is the suspect).

**No sound in Animal Crossing 3.0.3 on the Deck.** Two causes. The
renderer never opened an output: it does so at the first non-silent
frame, and there wasn't one, because the game (REV15) sends 0x188-byte
VoiceInParameters (float biquad filters, 0x18 bytes each instead of
0xC; every field from 0x3C on moves by 0x18) and the update dropped any
voices section not 0x170 x count. Both sizes are read now (a test checks
the long layout plays like the short one). And a cpal output that
failed to open fell back to the null sink for good, silently: it now
logs why, plays silent for two seconds and tries again, and reopens a
stream that errors or stops calling back for two seconds.

**Link's Awakening's crash at 0x90d0f20: LAS Recomp's fix, ported.** The
recompiler takes per-build hook sites (swrc-recomp hooks.rs: build ID,
offset, expected word; any mismatch and no site is used) and emits a
swrc_hle_try before each; la_jobs.rs registers the handlers. The
kick-off waits for the previous run's finish (base vtable back and
J+0x10 cleared) before rebuilding J; the two forwarders, given a null
delegate on a live job, wait for it (up to 1 s) and otherwise return 0.
40,500 frames clean before the soak was stopped; the long soak is next.

**Black flashes: a write-after-read hazard.** Lazy barriers covered
images written by ended passes, not a pass that renders into an image an
earlier draw sampled. Sampled images are noted per draw; a pass whose
targets include one gets a barrier first (~4-5 more a frame, no
measurable cost). SWRC_NO_WAR_SYNC=1 turns it off.

