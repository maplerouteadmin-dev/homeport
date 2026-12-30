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

## Steam Deck: a second GPU thread (5 December)

On the island the Deck's GPU queue thread was near the whole frame (it
translates the NVN command lists and records the Vulkan commands), so a
busy frame missed 30 fps. Change (vk/record.rs, new; vk/backend.rs,
vk/draw.rs): the queue thread still does everything that needs the back
end's state or guest memory (it resolves each draw to Vulkan handles and
copies what the draw reads), but the Vulkan calls inside a render pass
(begin and end, dynamic state, descriptors, buffer bindings, draws,
attachment clears) go in lists of handles and numbers to a recording
thread, one primary command buffer per pass. Commands outside passes
(uploads, copies, barriers) stay on the queue thread, in a command buffer
for each stretch between passes. A submission waits for the recording
thread, then submits all of them in the order they were begun, so the GPU
sees the same commands in the same order. Objects stay alive as before:
everything freed is freed after the submission that used it completed,
which is after the recording thread finished with it. SWRC_GPU_THREADS=1
is the one-thread path as before (the default is two; SWRC_GPUPROF also
keeps one, its timestamps are taken in one command buffer). A command
recorded on the queue thread while a pass is open would land after the
pass: logged once ("recorded outside its render pass"); none seen in the
runs below. A recording thread that stops is fatal at the next submit.

Measured on the Deck (ACNH 1.0.0, headless, handheld, the island in front
of the tent, ~3,800 draws a frame; averages of the 120-frame [perf]
blocks on the island):

| | queue thread (submits) | its draw recording | recording thread | fps (lowest block) |
|---|---|---|---|---|
| saves/2, one thread | 22.8 ms | 10.8 ms | - | 29.91 (28.1) |
| saves/2, two threads | 21.7 ms | 8.0 ms | 5.1 ms | 30.01 (30.0) |
| a later save, one thread | 26.7 ms | 10.7 ms | - | 29.85 (28.5) |
| a later save, two threads | 25.8 ms | 8.1 ms | 5.0 ms | 29.93 (29.1) |

The gain is small: about 1 ms a frame off the queue thread. The Vulkan
calls themselves were never the bulk of it. With two threads, a sampling
profile of the queue thread (perf, 15 s on the island) shows no driver
time left; what remains is the NVN side (draw_on 6.8%, execute_at 6.3%,
nvn::draw::execute 4.5%, stage_support 3.5%), memory copies in libc
(~14%, mostly constant and geometry copies), the CPU-texture change
checks (chunk_fingerprint and fingerprint, 8.2%), descriptors 3.8% and
guest_uniform 2.7%. The recording thread spends most of its time waiting
for lists. Cheaper uniform-buffer binding (dynamic offsets) would not
help much for the same reason: binding is not where the time goes. Next
for the Deck: the texture checks, the copies, and the NVN decode.

Link's Awakening on the Deck gains more: the village wander, unpaced,
frames 8041-9000, 38.7 fps with one thread and 48.9 with two (lowest
block 36.9 and 40.9; queue thread 7.5 and 6.8 ms, recording thread
1.8 ms; one run each).

Checked with both settings, pictures compared run against run (they
differ only by timing): Animal Crossing and Shield boot tests and Link's
Awakening village wander on the PC and the Deck, Animal Crossing 3.0.3
on the island on the Deck (4,200-4,350 draws: queue thread 22.4 -> 21.5
ms, recording thread 5.4 ms, 29.82 -> 30.00 fps), Odyssey from the save
after Cappy's scene into the Cap Kingdom on the PC.

## Steam Deck: texture checks ask the kernel first (5 December)

Without page write tracking (Linux), a CPU texture is found changed by
hashing its bytes now and then (every submission for a texture seen
changing, every 16 or 64 for steady ones, 4 MB slices of big ones). On
the island that was about 50 checks and 12 MB hashed a frame, all but a
hundredth of them finding nothing (SWRC_OPPROF's new "texture checks"
line). Full write tracking (userfaultfd, SWRC_WRITE_TRACKING=1) stays
off: its scans of every pool cost 25 ms a frame. What is new
(memory.rs `texture_pages_written`, vk/backend.rs `TexWatch`): guest
memory is registered with userfaultfd in asynchronous write-protect mode,
but only the pages of the textures being checked are ever scanned, and so
protected; a check first asks PAGEMAP_SCAN whether any page of the slice
it would hash was written since that slice was last asked about, and
hashes only if one was. Pages found written are remembered per page
(slots modulo 65,536: a shared slot only costs a needless hash), so a
scan for one texture doesn't lose a write to a page it shares with
another. Hashed as before whatever the scan says: a slice never hashed
since its upload, a verify (reinitialised) check, memory decommitted
since (zeroed pages read as unwritten; counted after the madvise), a GPU
write into guest memory overlapping it (imported memory; kept until its
submission has surely completed), and a slice last hashed more than 512
submissions ago. The cadence of checks is unchanged.
SWRC_NO_TEXTURE_WATCH=1: as before. Windows: as before (write watching).

Deck, ACNH 1.0.0 island (base1 save, frames 2761-3720, ~3,950 draws, no
SWRC_OPPROF: it costs the queue thread ~5 ms), two runs each: hashed
12 MB a frame -> 0; the scans cost 0.33 ms a frame; queue thread 23.0 and
23.6 ms -> 22.4 and 22.8 ms; fps 30.0 both. Smaller than the 8% the
profile gave the hashes: the scans and the kernel's side of them take
part of it back.

Not done, measured: the memory copies (~14%) are the constant and
geometry copies of guest_uniform (no host import on AMD Linux): ~5,400
copies and 6.4 MB a frame, nearly all made once per frame (a copy is
reused within a submission; with SWRC_CHUNK=1000 instead of 300, 10%
fewer copies). SWRC_CHUNK=1000 took ~2.4 ms off the queue thread (fewer
submissions) but the GPU waited 1.6 ms more; see the next section. The NVN side
(execute_at, draw_on, nvn::draw::execute) has no single hot spot in a
frame-pointer profile (`target-fp`): texture views 12%, descriptors 16%
(guest_uniform 14%) of the queue thread, inclusive.

## Steam Deck: fewer submissions (5 December)

The copies above are made per submission (the copy cache lives as long
as its submission slot), and each submission has fixed work on the
queue thread besides. SWRC_CHUNK, same window and save as above, no
SWRC_OPPROF ("busy" is the queue thread less its GPU waits):

| SWRC_CHUNK | queue thread | GPU waits | busy | fps |
|---|---|---|---|---|
| 300 (two runs) | 22.9, 23.0 ms | 3.0, 2.8 | 19.9, 20.2 | 30.0 |
| 600 | 21.6 | 3.1 | 18.5 | 30.0 |
| 1000 (two runs) | 20.2, 20.3 | 5.9, 5.6 | 14.3, 14.7 | 30.0 |
| 2000 | 19.1 | 7.0 | 12.1 | 30.0 |
| 0 (one per frame) | 18.7 | 6.6 | 12.1 | 30.0 |

The GPU starts later with longer pieces, so the waits grow, but the
thread's wall time still falls. A flat 1000 broke Link's Awakening on
the Deck, though (village wander, frames 7921-9000, unpaced: 53.3 fps
-> 37.9): at ~560 draws a frame it then submits once, at the end of
the frame, and the GPU (the limit there) starts late. So the first piece
of a frame stays at 300 draws, starting the GPU as before, and only the
later ones are 1,000 (SWRC_CHUNK_LATER) on Linux: Link's Awakening
submits as before, the island 5 times a frame instead of 13. Island,
two runs: queue thread 19.5 and 20.1 ms (GPU waits 5.0, 5.2; busy 14.5,
14.9), against 22.9 and 23.0 at 300; 30.0 fps. Windows keeps 300 for all
pieces (not measured there). SWRC_CHUNK=300 gives the old behaviour.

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
- Build: `cargo build` of the recompiled module in its own folder (the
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


# Super Mario Odyssey (0100000000010000)

Bring-up on 1.0.0 + the update (account dump, base NSP and the update as
its own NSP), started 4 December 2026, following docs/process.md. The
prior work was read first: the notes, with every source's licence, are
in the bring-up's research file (summarised under "Leaned on" below).

## Triage

- Dump: base NSP (5.6 GB) plus the update NSP (0.6 GB; its file name says
  1.3.0, v262144, and its CNMT is v4); `swrc extract` applied it and
  checked every RomFS block against the dump's hashes (5.3 GB).
- Modules: rtld, main, subsdk0, sdk. NintendoSDK 7.3 (the update): older
  than any game so far (NVN API 53.313 chosen from the SDK string).
- Build IDs of main: 1.0.0 `3CA12DFAAF9C82DA064D1698DF79CDA1`, the update
  `B424BE150A8E7D78701CBE7A439D9EBF`. Other recompilation projects call
  the update's build 1.4.1; it is the same program.
- The update: 101,628 functions, 5.96 M instructions, 99.98% translated
  (2 SIMD scalar gaps, 654 unallocated encodings: data in text), 16,211
  unresolved `br`, 2 suspect jump tables (0x89b65e4, 0x9c900e8). Recomp
  8 s; 155 C files, 513 MB; build 218 s (clang-cl), game.dll 132 MB.
- 1.0.0: 119,127 functions, 8.28 M instructions, 99.99% (1 SIMD scalar
  gap, 19 unallocated), 15,497 unresolved `br`, 6 suspect jump tables.
  1.0.0 exports its C++ symbols (121,108 names: sead, al, the game's own
  classes); the update is stripped (35,739 names, nearly all SDK).
- The RomFS keeps its shaders inside SZS (Yaz0) archives
  (ShaderData/*.szs), so `swrc shaders` finds none to prepare ahead.

## First boot: three stops

1. **No frame: the main thread spun in nn::hid's GetNpadStates.** SDK 7's
   reader takes the lifo's count, copies that many samples and starts
   again unless each sample's number follows the one before. Our writer
   kept one count for all of an npad's lifos; when the game set its
   styles (0x1f, then 0x7) the two-Joy-Con lifo joined with the count
   carried over: 16 samples promised, one there. Found with SWRC_PROFILE
   (12,001 of 12,001 samples in 0x9e05f80 itself) and the function's
   generated C. Fixed for every game: a lifo set that changes starts its
   count again (input.rs). Newer SDKs' readers never asked for more than
   was there, so they were unaffected.
2. **sead heaps without their lock** (not seen here: taken from Super
   Odyssey PC Recomp, where it was an allocation failing now and then at
   start-up in a heap with 392 MB free). The game makes some sead heaps
   without a lock because its loader threads share the main thread's core;
   on host threads they overlap. The recompiler hooks the instruction
   after the constructor's flag choice (hooks.rs, both builds, by build ID
   and instruction word) and the runtime sets the lock bit (smo.rs).
3. **The shader translator** has to be beside swrc (`dotnet build
   tools/xlate`); without it every draw is skipped and the log says so.

With those: 60 fps from the first frame, the controller screen, then
"Start / Start in Assist Mode" (the first-run choice) at about frame 700.

## The opening was black: a table drawn once

A on Start ran the opening (its subtitles showed, 520-620 draws a frame
in 85 passes) on a black picture. The render-target dump had the scene
lit and right in its HDR target; the pass after it, tone mapping, wrote
black. That shader's whole output is one lookup in a 3D texture (8x8x8,
B10G11R11): the colour grading table, which the game draws once when the
scene loads, one draw into eight layers. That draw was skipped: a draw
whose shader is still being translated, or whose pipeline is still being
compiled, in the background is left out, which costs a repeated draw one
frame and a one-off draw everything. SWRC_SYNC_PIPELINES=1 showed the
whole opening. For this game draws now wait for their shader and
pipeline (quirks.rs, `vk::pipeline::set_draws_wait`; SWRC_SMO_ASYNC=1
turns it off); other games keep the background builds. From an empty
shader cache the opening then plays whole: Bowser's airship, the fight,
Mario's fall, the cap in the propeller, at 60.0 fps with the first
scene's load at 19-45 fps while 1,400 shaders are translated.

## Into the Cap Kingdom

The opening ends, the game saves ("Saving..." shows), and Mario lies in
the Cap Kingdom with Cappy circling him, at 60 fps (frame ~7,600 from a
new game, about 2 min 10 s). The play guide ("Look Around") opens with
its picture a black box: the guide's clips are H.264 MP4s
(MovieData/*.mp4) through nn::movie, and the runtime's decoder takes
VP8/VP9 only, leaving the SDK's own in place for the rest
(`[movie] decoder type 1: the SDK's own`). SWRC_PRESS gained RUP, RDOWN,
RLEFT and RRIGHT (the right stick) to answer the guide: the camera turns
with it. Leaving and starting again loads the save ("Next Objective:
Cappy of the Cap Kingdom" on the world map, then the same scene).

## Mario "never gets up": the guide wants the camera raised

Mario lay there with Cappy circling through 4,000 frames of A, B, Y and
both sticks, which looked like a hang. It isn't one. 1.0.0's symbols name
the scene's states: OpeningStageStartDemo goes Wait, BeforeCameraAuto,
CameraAuto, CameraTutorial, WaitShowStandUpGuide, WaitStandUp, StandUp.
exeCameraTutorial (0x80d9194 in 1.0.0) shows the "Look Around" guide and
leaves only when the angle between the camera's direction and a fixed
axis passes a threshold (al::calcAngleOnPlaneDegree): the player has to
raise the camera from looking straight down to the horizon. Turning it
left and right (what the first scripts did) never ends it. Holding the
right stick up for a few seconds does: the guide changes to "Jump", a
press stands Mario up, the HUD comes on, the game saves, and he runs and
jumps about the Cap Kingdom at 60 fps (run `wake2`). Nothing to fix in
the runtime; the play guide's clip and the motion sensors were not it.

## A null read one load in eight: threads of one core

The load from the title into the game crashed now and then (2 of 22
loads): the main thread read a null pointer in the audio update (guest
0x858b530 in the update's build: four mix values applied to an entry
whose target was gone). Super Odyssey PC Recomp's kernel notes name the
same crash: a helper thread on the main thread's core, at a lower
priority, deletes the scene (HakoniwaStateDeleteScene, AudioDirector's
finalize) and on a console never runs during the main thread's audio
update. Its answer is ours too: emulated core scheduling (sched.rs, as
for Link's Awakening), now on for this title (quirks.rs; SWRC_NO_CORES=1
turns it off). 14 loads in a row ran clean with it, at the same 60 fps.

## Shaders ahead of play

`swrc shaders` found nothing: the game keeps its shaders in SZS archives
(ShaderData/*.szs: Yaz0 over SARC), most of them BNSH files inside
.bfsha (17,084 programs), the rest in the older SHAB format ("BAHS").
The command now opens .szs archives and reads every BNSH inside.
The keys didn't match the ones the game asked for, though: this NVN's
control section is 0x848 bytes (its own header says so at 0x20) and we
read 0x880, so the key took in 0x38 bytes of the file's next record,
which holds addresses once the game has loaded the file. For this title
those bytes are zeroed, in the runtime and in `swrc shaders`
(`vk::shader::set_trim_control`). Other titles' keys are left as they are.
17,021 programs prepare in about eight minutes, none failing. Of the 433
shaders one load of the Cap Kingdom uses, 143 were then ready; 130 are
variants made for a draw's state (never prepared ahead, in any game) and
166 sit in the SHAB archives, whose table of code blobs isn't read yet
(there are more blobs than control sections, so they don't pair off in
order).

## After a fall: the scene comes back white

Fixed (see "Found" below). Mario runs off the island, the iris closes, and after the restart
the ground is blown out to white (run `nav3`, frames 5050 on; `white1`
has that frame's targets). The lit HDR target is already white, at both
1600x900 and the dynamic 1440x810, and several of the small cube faces
the lighting reads are solid white: what the scene's restart draws
again (the environment maps, perhaps the exposure) comes out wrong the
second time. Not seen before the first fall.

Second look (still open). What is known:

- It is the kingdom's ground fog, not exposure or lighting: a smooth
  white layer with soft edges over the hills, Mario's cleared patch in
  it, sky, moon and HUD untouched. It is there on the first frame the
  iris opens (brightness of the lower half every ten frames, run
  `wt_step`), not something that builds up.
- It is intermittent: the same script gave the white scene in 6 restarts
  and the right one in 2 (`wt_async`, `wt_final`: the right ones), so it
  hangs on timing, not on a fixed sequence of draws.
- It does not depend on draws waiting for pipelines (SWRC_SMO_ASYNC=1
  gave one of each), on the image heap (SWRC_NO_IMAGE_HEAP=1) or on core
  scheduling (SWRC_NO_CORES=1).
- A load from the save without a fall has always been right.
- The game reads the fog's height textures on the CPU
  (al::getF32FromLinearTextureF16; Super Odyssey PC Recomp's
  docs/FOG-READBACK.md). A hook that writes the texture back before the
  read was added (smo.rs, SWRC_SMO_FOG_READ=1; off by default) and made
  no difference to this.

Found (5 December). The fog is an al::OceanWave: a sheet of 32,766
vertices whose shader sets each vertex's height from three textures, one
of them a top-down depth picture of the ground (al::OrthoDepthTexture,
512x512 R16F), which is why the fog lies in the valleys. That picture is
drawn once when the scene starts: three depth draws, then eight blur
passes. Raw dumps of it (SWRC_DUMP_RAW=1) from a good and a white restart
were the same inside and differed in an eight-texel frame round the
edge: 0.41-0.49 on a good one, rising to 0.79-0.85 on a white one. The
fog's shader samples the picture clamped to its edge, so ground outside
it takes the edge's value (not checked, but it would be why a thin frame
moves the fog over the whole start of the kingdom).

The frame came from the blur's samplers. The game keeps one sampler
object per blur pass and registers it in the pool again, under the same
id, whenever a user changes its settings; the log of registrations
(SWRC_VIEWLOG=1) shows each of the six set to linear / clamp to edge and,
in the next batch of registrations (about a frame on), to clamp to
border or back. A draw names its sampler by id and the descriptor was
read when the draw ran, on the GPU thread: on time it read clamp to
edge; late (the scene has just loaded) it read the later clamp to
border, and the blur pulled the border colour in. At the first load all six read
(5,1,7,7); at a restart the same passes read a mix of 7s and 5s
(SWRC_DRAWLOG_KEY, new: one shader's draws with their samplers, cheap
enough not to move the timing; logging by size made every restart white,
which is what pointed at timing on our side).

Fix, for this title (quirks.rs): the sampler descriptor is copied when
the texture is bound (BindTexture/BindTextures are recorded with it) and
the draw uses the copy. 16 restarts of 16 right with it, among them four
under the logging that had made every one white; with it off
(SWRC_SMO_LATE_SAMPLERS=1) 2 of 3 white again in the same batch. Other
titles still read the pool when the draw runs.

Not the cause, though real: every CPU read of the fog's textures is zero
without the read-back hook (the depth picture and the 128x128 wave
field; SWRC_SMO_FOG_LOG=1 logs the reads). The picture stays right with
zeros; what the reads steer (Mario's and Cappy's ripples) is unchanged.

The yellow strip at the right of the first screen is the game's own (the
boot layout slides the picture left and shows the strap notice).

## After Cappy's scene: the ground lit white

Steered live (SWRC_PRESS_LIVE) from the Cap Kingdom save to the bridge:
Cappy's scene plays (the talk, the flashback, Cappy becoming the cap), the
"Throw Cap" guide comes up, play resumes and the game saves. From the
flashback on the ground, the bridge and the roofs were lit flat white.

Found (5 December): the frame's ambient occlusion picture (half size,
two channels) was one flat value, and the pass that draws it bound its
depth picture and its 4x4 noise texture with sampler id 0, where a good
frame has three ids. Three more passes had lost theirs the same way. The
engine keeps a table of the samplers in use, found by a 16-bit key and
then compared with `nvnSamplerCompare`
(agl::driver::NVNMgr::registerSampler / isEqual, by 1.0.0's symbols); the
runtime did not have that call and answered 0, never equal, so every
sampler took a row of its own: all 3,840 ids of the pool were handed out
within one load (SWRC_SAMPLERLOG, new), about 640 in use in a frame, and
some scenes in there was no row left for a new sampler.

Fix (shared, nvn/objects.rs): `nvnSamplerCompare` and `nvnTextureCompare`
compare what the two objects were made with. The same load now registers
169 ids.

Checked with it: a plain load, three falls and restarts (not white), the
Animal Crossing and Shield boot tests. Not yet checked: a run through
Cappy's scene itself (the scripted route to the bridge kept going wrong;
it was steered by hand the first time), so the white ground there is
explained and the cause removed, but not seen gone.

## The play-test: fog over Mario, pacing, cutscene sound (5 December)

The first windowed play (the update at 2560x1440, resolution scale 1.33,
FXAA, 16x anisotropic filtering) gave four findings.

**Fog over Mario.** In the Cap Kingdom's valleys the fog covered Mario.
The game reads the fog's textures on the CPU
(al::getF32FromLinearTextureF16) and, with nothing written back, read
zeros. Super Odyssey PC Recomp found this first (docs/FOG-READBACK.md,
MIT): with the texels read back the fog clears round Mario, and its
1.0.0 trace reads 0x384f at depth texel (257,390). Ours, the update, now
reads 0x3843 at (257,381). Same route from a save, shots every 60 frames
(runs m_off*, m_on*, m_w*, m_still): without the read-back Mario was
lost in the fog at the low-camera point in about three runs of four; with
it he stayed visible in about half, the fog pressed down round him. So it
helps and is on, but the fog's height still varies from run to run, also
with the read-back that waits for the GPU; why is open.
The first version waited for the GPU on each read: 1.6-1.9 ms of the
game thread a frame, and a drain of the GPU queue. Now the GPU thread
copies the two textures at each submission that drew them, and the game
thread takes the newest copy once that submission is done (it waits for
that one submission, never for the backend or the queue): 0.03-0.18 ms a
frame, copies a frame old (SWRC_SMO_FOG_STATS=1). A version that took
the backend's lock from the game thread found the GPU thread holding it
on 6,000 of 9,600 reads, so its copies were two to four frames old, and
Mario faded into the fog again. Odyssey only (its hook); other titles
register no textures. SWRC_SMO_FOG_READ=0 off, =wait the waiting read.

**Pacing.** The log had 49 windows of 120 frames at 65-75 fps: the vsync
clock counted DwmFlush's returns, and on this 180 Hz desktop they came
too often and too seldom (gaps of 2-10 ms where a refresh is 5.56). The
clock now counts refreshes by time: the period and the last refresh's
time from DwmGetCompositionTimingInfo, a thread sleeping to each refresh,
the phase pulled towards the compositor's four times a second (shared,
vsync.rs; SWRC_VSYNC_FLUSH=1 the old way). Windowed, from the same save:
Odyssey 60.0 in every 120-frame window but a scene load's (DwmFlush:
56-66); Animal Crossing 30.0 (DwmFlush: 30.0-34.0); Link's Awakening,
held by its own frame time (28 ms), 33-36 either way. The clock's ticks:
gaps of 4.4-7.7 ms round 5.56 (DwmFlush: 2.1-10.5).

**Cutscene sound skips.** Not the audio renderer: DemoSoundSynchronizer
(1.0.0 symbols, trySyncCommon at 0x800d4fc) pauses a cutscene's sound
whenever it runs six frames or more ahead of the picture, so a cutscene
below 60 fps skips. The opening ran at 42-45 fps in the play log (about
1,200 draws a frame, the GPU thread's submissions 19 ms). Counters for
the record (`[audren] gaps` lines; SWRC_SCHEDLOG=1 for waits for a core).

## SHAB shader archives

`swrc shaders` now reads the SHAB ("BAHS", version 9) archives too: a
region of 0x20-byte records, one per stage of each program variation
(size, stage, code offset into the code region, control section offset),
then the code; the code region starts at the word at 0x1C and a code's
length is in its control section, as in BNSH. 8,340 more programs
(25,361 in all; 39 s on top of 76 s for the BNSH files). A load of the
Cap Kingdom from a save with a copy of each cache (tools: the bring-up's
shtest.sh): translated during the load, empty 639, BNSH only 381, both
285 (215 of them variants made for a draw's state, which nothing
prepares); the worst frame 1.66 s, 1.22 s, 1.15 s. What is left in that
frame is pipelines (228 made, 0.46 s) and reading cached shaders (391,
0.40 s), both cached after the first play.

## The play guide's clips (H.264)

The guide's clips (MovieData/*.mp4, H.264 480x272 with B-frames) now go
to the system's own decoder (h264.rs; nothing bundled): Media Foundation's
H.264 decoder on Windows, and on Linux libavcodec loaded at run time
(sonames 58-62), with black pictures where there is none. movie.rs's
decode thread takes it as it took libvpx. Two things made it work: the
track format has no csd-0/csd-1, the extractor passes the whole avcC
record under "avcc"; and both decoders are put in low-latency mode,
because the title gives no more input until a picture comes out (Media
Foundation held the first pictures back for reordering and the guide
waited). The "Look Around" clip plays (run mv4). Codex wrote h264.rs from
a brief; checked here with an MP4 (cargo test h264 -- --ignored, with
SWRC_H264_TEST=<file>) and in the game. SWRC_MOVIE_AVC=0: the SDK's
decoder, as before. Not yet tried on a Steam Deck.

## Occlusion tests: the town's hidden objects

At the play-test's settings (scale 1.33, FXAA, 16x anisotropy) the Cap
Kingdom start (the town behind the hills) ran 50-58 fps windowed with the
GPU thread's submissions at 15 ms a frame for about 1,250 draws; the
opening's 600-draw scenes held 60 at 9.5 ms (runs pw_user, pw_cap). Draws
are half of that time (about 6 us each to prepare and record). 490 of the
1,250 are under a render condition: the game draws each object's bounding
box between a samples-passed counter reset and a report, then the
object's meshes under SetRenderEnableConditional on that report, so a
console's GPU drops the hidden ones. Here every counter read 1 and all of
them were recorded. Skipping all 490 (an experiment, wrong picture) gave
10 ms and a steady 60, so they were worth testing for real.

vk/occlusion.rs counts the boxes' samples with Vulkan occlusion queries
(one pool per submission slot), reads the results back as soon as the
timeline passes their submission, and a condition whose last two tests
passed no samples skips its draws on the CPU. The guest's own report
memory still reads 1. Odyssey only (quirks.rs); SWRC_SMO_OCCLUSION=0
draws them all. Two windowed runs each way (ab_occ.sh): 225 of 476
conditions skipped a frame, 1,242 draws down to 1,017, submissions
13.3-14.8 ms down to 11.7, fps 54.6/58.7 to 59.0/58.7. The price is a
frame's lag: with the camera turning, 5-44 skips in 120 frames (of about
26,000) were of objects the same frame's test showed visible, drawn a
frame late; 5-7 a window while the scene settled after the load, none with the camera still after that (runs rot1b, rot1c). A console
skips them the same frame; a host GPU's condition (VK_EXT_conditional_
rendering) would too but saves no recording time, which is the cost here.

The cap "not seen in flight" (an earlier run, k_y1) does not happen on
this build: thrown at frame 1700 from the Cap Kingdom start, Cappy flies
out in front of Mario and back, with the fog read-back on and off (runs
cy1, cy0). With it off the ground fog stands taller and the cap fades into
it at the far end of the throw; k_y1 had that thick band in front of Mario
with the camera lower, the likely reason it hid the cap. A scripted walk
on from there (5,400 frames) ran without a crash or stall at 60 fps.

## 1.0.0

Builds in 632 s (two files fell back to lighter optimisation), game.dll
178 MB. It stopped in GameSystem::init: nn::atk's
HardwareManager::RequestUpdateAudioRenderer aborted. 1.0.0's SDK speaks
the audio renderer's REV3, and the update's answer carried the render
info (the elapsed frame count), which came with REV5; the old reader
aborts on output it has no place for. The answer leaves it out below
REV5 (audren.rs; no other game here is that old). With that 1.0.0 boots
the same way and plays the opening at 60 fps.

## Leaned on

- Super Odyssey PC Recomp (github.com/Simon3Sarkis/super-odyssey-pc-recomp,
  MIT; built on Power Moon Recomp and LAS Recomp, both MIT): the build
  IDs, the heap-lock finding and its two sites, and the warning that the
  game relies on threads of one core never overlapping (it emulates the
  cores; ours is sched.rs, not turned on for this game yet).
- OdysseyDecomp (github.com/MonsterDruide1/OdysseyDecomp, no licence
  stated: read, nothing copied): names and the boot flow, against 1.0.0's
  own symbols.
- Open: the play guide's H.264 clips; the SHAB shader archives; the cap throw seen on
  screen and play past it; emulated cores if a race shows; the Steam Deck.

### Odyssey's occlusion tests and the two GPU threads

Merging smo-next with the two-thread split: the occlusion queries
(vk/occlusion.rs) are begun and ended in the render pass's command buffer,
which on the two-thread path belongs to the recording thread. For now the
recording thread stays off while occlusion tests are on (Backend::new,
enable_occlusion), so Odyssey records on one thread as before; other games
keep both threads. Checked: ACNH and Shield regress exit 0 at 30.0 fps
(ACNH logs the recording thread), Odyssey from after_cappy at the user's
settings 60.0 fps with 228 of 476 conditions skipped a frame.

Now Odyssey has both. occlusion.rs no longer records anything itself: it
keeps the bookkeeping and hands back the query to begin or end, which the
back end records in the pass (one thread) or sends to the recording
thread as Cmd::Query, in order with the pass's draws. The pool's reset may
not be in a render pass, so with two threads it goes in a command buffer
of the queue thread's, opened just before the submission's first pass
(and so before it in the submission); a query is only begun once its
slot's pool has been reset this submission. Results are read as before,
when the timeline passes the submission or at the slot's fence.
SWRC_GPU_THREADS=1 is the old path, SWRC_SMO_OCCLUSION=0 still draws all.
Headless from after_cappy at the user's settings, standing still, frames
1500-3000 (ab_thr.sh; runs th_g1_*, th_g2_*, th_g2o0_*): one thread
submits 8.44/8.06 ms a frame, two threads 8.34/8.51 (the recording thread
2.5-2.9 ms; the queue thread's own draw recording 3.5 -> 2.6-2.9 ms), two
threads with occlusion off 9.27/9.05 at 1,242 draws; all 60 fps, 228
conditions skipped a frame either way, none of them visible by then. So
on this desktop, headless, the second thread is worth little here: the
queue thread's time is the draws' resolving, not their Vulkan calls (it
was the Vulkan calls that cost on the Steam Deck). The shots match: the
same objects with one thread and two (th_cmp.png); what differs between
runs is the height of the ground fog, which differs from run to run
anyway (next section).

### Odyssey's fog: why its height differs from run to run

The fog read-back helped Mario stay visible at a low camera in about half
the runs, and the fog's 128x128 wave field (al::OceanWave's displacement,
RGBA16F, linear copy at 1a8438000) was much stronger in some runs than
others. Followed back (runs fr_*; SWRC_RTLOG, SWRC_DRAWLOG_KEY,
SWRC_WATCH):

- The wave field is an FFT ocean. Its spectrum (128x128 RG16F,
  1a6121000) is drawn once, when the scene starts, by ps_b3d10eb5 from a
  256x1 RGBA16F table of random numbers (1a5f26000) and the wind (0.5,
  0.866), speed 40, the same in every run. The spectrum differs per run
  (its largest value 15.7, 20.2, 34.1 in runs fr_dc, fr_db, fr_da) and the
  wave field with it (sd 136, 156, 188).
- The table is written once by a loader thread (guest 0x8705750 in the update's main)
  with numbers from a sead::Random it makes with Random::init()
  (0x896e150): seeded from an SDK import of the tick counter, as sead's
  Random::init() does. The table differs from run to run (fr_w1, fr_w2).
  So each scene load draws a new sea, on a console too.
- Within one run the field also swells and falls back over some 800
  frames (one texel's value, read by the game every frame: -230 to +206
  in fr_rip1, -338 to +272 in fr_rip1b; the shots of th_* standing still,
  th_fog.png). Where Mario stands, the fog's surface is the depth picture
  (the same every run: the game reads 0x3843 at (257,381)) plus this.

So which copy the game reads is not the cause (the waiting read-back,
exact to the frame, also lost him two runs in four), nor an uninitialised
texture: the fog under Mario is higher or lower by a random sea per load
and by the swell's phase. Nothing was changed for it; whether a console
hides Mario the same way at those moments was not checked (no console).
Seen on the way: a frame's reads can come from two copies (the newer one
lands mid-frame; texel (1,60) read 0xcc68 five times, then 0xccbd, in
frame 2000 of fr_rip1). SWRC_SMO_FOG_LOG lines now carry the frame.
Super Odyssey PC Recomp's FOG-READBACK.md (MIT) has the read-back; it does
not cover the wave field.

### H.264 on Linux: planes with a negative stride

h264.rs copied an FFmpeg plane with a negative linesize upside down: row
y is at data + y * linesize whichever way the rows run, data pointing at
the top row. Now it is read that way (plane(), moved out of the Linux
module so a test runs everywhere). Not built for Linux here (the cross
check stops at alsa-sys); the Steam Deck was busy.

# Super Smash Bros. Ultimate (01006A800016E000)

Bring-up on the base game + the 13.0.5 update (account dump, base NSP
14.6 GB, the update as its own NSP 3.9 GB), started 6 December 2026,
following docs/process.md.

## Leaned on

- OpenSmash-Ultimate (github.com/OpenSmash-Ultimate/OpenSmash-Ultimate):
  a static recompilation of 13.0.5 to a Windows program, the merge of
  WindowSmash and ssbu-recomp. GPL-3.0: read for understanding only, no
  code copied.
- nxnative (github.com/seedds/nxnative, dm/games/01006A800016E000; MIT):
  a static recompilation of 13.0.5 for Apple devices. Its README and
  patches are the main source for this bring-up (credited where used).
- The prior-work notes, with every source's licence, are in the bring-up's
  research file (32 findings; Codex did the reading).

## Triage

- Dump: base NSP (14.6 GB) plus the 13.0.5 update NSP (3.9 GB); `swrc
  extract` applied it and checked every RomFS block (17.6 GB, almost all
  of it `data.arc`). Modules rtld, main (41 MB compressed, text 0x39c8440),
  subsdk0, sdk; NintendoSDK 8.2 (NVN 53.313). Main's build ID
  21450C647B8C5940ED5B68218EA128FD3C5D597D.
- Main and the SDK: 167,534 functions, 54.5 M instructions, 99.99%
  translated (3 FP scalar, 2 SIMD scalar gaps; 920 unallocated encodings:
  data in text), 23,891 unresolved `br`, 7 suspect jump tables. Recomp
  2.5 min, 530 C files, 4.5 GB; build 60 min on 8 cores (clang-cl; many
  files fall back to lighter optimisation after 5 min), game.dll 1.1 GB.

## The engine reserves 62 GB at start

First boot: a host crash at the first `nn::os::AllocateAddressRegion`,
from main+0x37c9a64, before nnMain: the nu:: engine allocator's static
constructor asks for 0xf80000000 bytes (the console's 64 GB alias region
holds it; our whole guest reservation is 64 GB). nxnative cut it to 4 GB
with 11 instruction patches in four functions (every constant derived
from the region's size). The recompiler now has per-build instruction
patches beside its hook sites (hooks.rs, applied to the image before
analysis, all or none); the 11 words were checked against this dump.

## Fighters are NROs inside data.arc

The fighter, item and common code is 98 NROs (203 MB) inside data.arc,
registered by 14 NRRs in `romfs:/.nrr` (764 hashes, 666 of them obsolete
copies still in the archive) and loaded through nn::ro as they're needed.

- `swrc nros --romfs game/romfs --out game/nro` (Codex: a data.arc reader
  in swrc-formats, pure-Rust zstd) writes the 98 current ones.
- `swrc recomp` takes them (`--nros`, default `nro` beside the ExeFS) as
  *late* modules after the NSOs, in name order: recompiled into the same
  image but not mapped at start (swrc_modules.json `late`, `module_id`).
- `ldr:ro` / `ro:1` (services/ro.rs): MapManualLoadModuleMemory finds the
  module by its NRO module ID, maps its segments at its fixed address and
  copies the program's bytes there; the game's own nn::ro relocates and
  links, as on the console. Unmap unmaps.
- Size: lifted as they were, the NROs made 3.46 M functions and 23.4 GB
  of C: the fighter scripts have a C++ landing pad every few instructions
  (2.78 M), each lifted as its own function with the shared cleanup after
  it. Landing pads in late modules are no longer seeds (an exception that
  comes is learned at run time): 455 k functions, 7.1 GB of C with main.

## First boot to the fighter select screen (6 December)

With the 4 GB cut, in order:

1. **AllocateAddressRegion still crashed: VAMM off.** nn::os's
   VammManager (the SDK's virtual address memory, which the engine's
   address region comes from) is set up only when GetInfo 16 (the
   process's system resource size) is nonzero; we answered 0. Smash's
   NPDM asks for 16 MB (offset 0x14), every other game here 0. GetInfo
   16/17/20 now come from the NPDM; such a process gets an 8 GB alias
   region at 32 GB (the 4 GB one can't hold a 4 GB region and its guard),
   and svcMapPhysicalMemory / svcUnmapPhysicalMemory (0x2C/0x2D) map and
   unmap the pages of a range there.
2. **A switch the jump-table search missed** (main 0x83db950): between
   the `add` into x8 and the `br x8`, fifteen vector instructions, one of
   them `fmul v8.4s`, which the backwards search took for a write of x8.
   FP/SIMD writes are skipped now: 16 more tables in main.
3. **mii:e** was a stub with no database object: a minimal Mii database
   (empty, six default Miis).
4. **nn::hid asserted in GetVibrationDeviceHandles**: the npad's style
   set had two styles (Full Key and Joy-Con pair, which Animal Crossing's
   party play needs). Smash gets one style per controller (quirks.rs).
5. **Fibers.** phx::Fiber jobs run on nn::os fibers, which switch stacks
   in DispatchFiberContext (push callee-saved, store sp, load the other
   sp, pop, ret). Recompiled code can't return into another stack's
   frames: each guest fiber now runs on a host fiber of its own (Windows
   fibers; ucontext on Linux) with its own Cpu, and DispatchFiberContext
   is replaced (fiber.rs). A fiber resumed by another thread takes that
   thread's identity (user pointer, TLS registers).
   With that: the opening movie, whole, at 60 fps.
6. **setjmp** was spelled `__setjmp` in the symbol the image kept, so its
   call sites weren't resume points: a longjmp at the title stopped there.
7. **The offline web applet** (0x17, at the first menu) must answer a
   WebCommonReturnValue (0x1010 bytes: exit reason, last URL, its size);
   nn::web asserted on our 16 bytes.

Then: the title, the first-launch spirits, the main menu, and the fighter
select screen, steady at 60 fps (4,200 frames, exit 0). The game loads
its first NROs on the way (ldr:ro); with main alone it carries on without
them until a match needs a fighter.

## First match (7 December)

A Solo Battle against a level 3 CPU plays. Seen: the countdown, the
stage, both fighters, damage, a lost stock, the music track name, 60 fps.
Headless runs use a press script from boot. What it
took after the fighter select screen:

1. **The late modules' code in a DLL of its own** (game_late, from the
   98 NROs: 1,270 C files).
2. **Returns into the other DLL.** A return address in game_late, met
   in game.dll's glue, wasn't found: SwrcHost gained a `lookup` callback
   (V3; V1/V2 tables still load), so swrc_return_to and swrc_ijump find
   functions in both.
3. **Landing pads in the fighter scripts.** lua2cpp stops a script by
   throwing L2CExceptionShutdown, so any fighter's pads may be landed on.
   Each pad as a function of its own copied the rest of its script: 18 GB
   of C. Late pads are now walked in block mode: a forward branch starts a
   shared function (also block mode) and falling through into a pad
   tail-calls it. 9.6 GB of C (7.7 without pads), 4.2M functions.
4. **The late DLL past 2 GB** (2.16 GB at /O2) wouldn't load. game_late is
   built at /O1 when its C passes 4 GB (SWRC_LATE_OPT overrides): 1.8 GB.
   Each module has its own build stamp, so this leaves game.dll's
   objects alone.
5. **Shader control sections.** NVN reads a program's control section at
   nvnProgramSetShaders, and Smash frees its copy after. We read it at
   bind time, which gave garbage (lengths like 0x24924924) and no
   fighters or stage. It's now copied at SetShaders and kept under a
   tagged handle (draw.rs keep_control). A failed stage is retried when
   its control section changes. The shader code cap is 64 MB (one real
   program declares 10 MB; 4 MB made every frame black).
6. svc: the ASLR region ends below the VAMM alias region, and unmapping
   physical memory takes only Normal pages: the time service's shared
   memory landed in the alias region and was handed out or unmapped.

7. **Callbacks registered with adrp+add** (a dispatcher at 0xb8ffdfc
   calls them) were found by the pointer scan but rejected: the
   plausibility walk failed on any unsupported instruction among the
   4,096 it follows, tail calls included. For main-program addresses it
   is lenient past the first 16 instructions now: about 100 more
   functions, and the learned ones stopped coming.

Then a whole 2:30 timed match against a level 3 CPU to the results
screen (Kirby won), 17,500 frames at 60 fps, no fatal.

ACNH and Shield, headless with this runtime: exit 0, 30 fps, rendering
(their DLLs weren't recompiled; the analysis change reaches them on the
next recompile).

## Colours (7 December)

Matches were tinted neon (green skies, purple stone), some stages black
with shards. A render target dump (SWRC_DUMP_TARGETS) showed the HDR
scene right and the tonemap pass wrong. Its colour grading cube, a
16x16x16 RGBA8 3D texture from the game's files, is block linear with
GOBs stacked in Z (block depth 16); we read 3D textures as separate 2D
slices, so the cube's slices were mixed. 3D textures with a block depth
are recorded at nvnTextureInitialize and reordered into slices on upload
(layout.rs slices_of_3d). Stages now show their real colours.

Ruled out on the way: the vertex buffer mirror (SWRC_NO_MIRROR made no
difference), compute (no compute shader in a match writes images).

Open: a null read at a match start (guest 0x82b78c0, a thunk handed a
null object; 2 runs in about 30; fixed later: an invalid Mii, see
below); 4 suspect jump tables.

## Stages from stale memory (7 December)

Most stages drew giant flat slabs, black scenes, invisible fighters;
which ones changed from run to run (stage and opponent are random), and
the slabs flickered frame to frame. A wing of the plane on the
Wii-Sports island stage drawn across the screen at the countdown said
it was models, not scenery; the shadow map was full of junk triangles.

Ruled out: the instruction translation (tools/fuzz_lift.py now reads
NROs and directories: main's 49,747 SIMD/FP words and 80,000 of the
NROs' 135,668 data-processing words against Unicorn, one edge case,
FRSQRTS of a denormal times infinity), a single shader (SWRC_SKIP_CYCLE
and SWRC_SKIP_IDX cycle skipped shader groups or draw-number ranges
through windows of frames, so one run shows the same stage with and
without each), the mirror, the recording thread.

Three faults in how guest memory reaches the GPU, the last the big one:

1. Imports can overlap (a chunk made around a later pool starts below an
   earlier, smaller chunk). The lookup took the nearest import below an
   address and gave up when that one didn't reach it, so a compute
   shader's storage buffer (Smash skins on the GPU, into vertex buffers)
   was bound as a copy and its writes were lost. It now looks further
   back.
2. When the chunk's start was taken by an import that didn't reach the
   pool, nothing was imported and the range was copied. The pool is now
   imported by itself (SWRC_NO_SELF_IMPORT=1 for the old way); a copy
   that remains is reported once.
3. A Vulkan import holds the physical pages it was made over. Guest
   unmap decommitted pages (VirtualFree / madvise) and a later map
   committed new ones at the same address: inside an imported chunk the
   GPU kept the old pages, the title wrote the new. Smash unmaps and maps
   heap memory inside imported chunks during a match. Imported ranges are
   now recorded (memory::pin) and an unmap inside one zeroes the pages
   instead of decommitting them. Every stage tried since draws right.

Also: a storage buffer found through a c0 descriptor is bound from its
address rounded down to 16 (the translator's GlobalToStorage offsets are
from there); none unaligned seen in Smash.
Recompile ~4 min, late build ~65 min at /O1.

### Four players, and a hitch every 16 pipelines (7 December)

SWRC_PLAYERS=4 with per-player press scripts (P2.A, P3.LEFT...): players
2-4 join on the fighter select screen, pick and fight to TIME, all four
inputs live. The hands all start on the same spot, so each needs its own
offset to land on a different fighter.

The match dipped to 47 fps at times: single draws of ~200 ms. SWRC_OPPROF
now names any op over 50 ms ([slowop]) and the draw phase ([slowdraw]);
the time was in `prepared`, in the pipeline cache's `collect`, which
saved the whole Vulkan pipeline cache every 16 new pipelines on the GPU
thread. Smash's is 86 MB. The save now runs on a thread of its own
(skipped while the last one runs; a final save at exit waits for it).
After: every two-second window of a four-player match at 59.9 fps or
more.

Fiber jobs now set the crash handler's current Cpu, so a fault inside
one gives the fiber's backtrace, not the parked thread's (the 0x82b78c0
match-start fault; found below).
The lifter handles FCVT single/double to half (3 in Smash), fuzz-checked.

### The match-start crash: an invalid Mii (7 December)

The ~4% fault in 0x82b78c0 (reading 0x48b4) under the phx job system.
Not ordering (STLR/LDAR now keep ARM's order anyway: no change in the
rate) and not GPU writes: a crash dump of the context object (x24, now
printed with SWRC_CRASH_REGS) showed NVN memory pools ("NVmp") and a
null at +0x288. That pointer is a Mii model's 0x48d8-byte buffer, set
only if nn::mii::ParamCharInfoAccessor::IsValid passes (the stubs at
0xb9c5510/20 name it, by import order). Our mii service's plain Mii had
its fields a few bytes off the CharInfo layout: eyebrow rotate 12, mouth
scale 10, eyebrow y 0, out of range, so every Mii was invalid; the
model was skipped and used anyway. The CharInfo is now the default Mii,
field by field (a test keeps the ranges). 0 crashes in 45 match starts
after, 2 in 45 before.

## Smash on the Steam Deck, compiled with the PC's help (8 December)

- Preparing on the Deck alone: game.so took 5.5 hours (530 files), and the
  late module's 1,270 files were heading for another five. The PC
  compiled the remaining 548 for the Deck (clang 22, Linux target, the
  Deck's headers) in about 40 minutes while the Deck kept going; the
  Deck then linked. Homeport now does this itself: Compile on > My PC
  (`swrc_recomp::remote`, over the save sync link).
- game_late.so failed to link on Linux: 2.0 GB of code and data,
  "relocation truncated to fit". Its unwind tables were 15%: without
  them (objcopy here; `-fno-asynchronous-unwind-tables` for the late
  module from now on) it is 1.9 GB and links.
- Played headless on the Deck from a fresh save (soak press script,
  20,000 frames): opening, menus, two matches against a CPU, no crash.
  Menus 60 fps; matches mostly 52-60 fps with dips to 28-40 at match
  starts and transitions (first run: shaders translated as they came).
- Compile on > My PC, tried between the Deck and the PC (8 December):
  Super Mario Odyssey 1.3.0's 155 files (513 MB of C) built on the Deck
  in 2 min 33 s with the PC compiling ten at a time (`swrc build` with
  SWRC_HELPER, `swrc compile-helper` on the PC through an SSH tunnel:
  the Windows firewall blocks a new program's port; Homeport's own port
  is the one users get). The module ran the opening at 60 fps.

### Stages black or flat on the Deck: lost compute writes (9 December)

A 30-minute run on the Deck (108,000 frames, a screenshot every 6,000)
showed Great Plateau Tower under one huge flat brown shape, and another
stage cut off on the right in white streaks. With a screenshot every
600: whole matches with only the HUD on black, and frames covered in
flat red, brown or grey slabs, on most stages. The PC's two-hour soak
never showed it.
- SWRC_SYNC_GPU (the game waiting for every submission): no help.
- SWRC_HOST_IMPORT=1 on the Deck: every stage right, at 13 fps.
- The PC with SWRC_NO_HOST_IMPORT=1 (copying, as the Deck does): broken
  like the Deck. Without copy reuse within a submission: still broken.
So it is copy mode, not the Deck. Smash skins its models in compute
shaders writing storage buffers its vertex shaders read; copied, those
writes went to the copy and were lost (the same giant slabs fixed for
imported memory on 7 December, imported_at).
Now, for Smash (quirks.rs; SWRC_IMPORT_WRITTEN=1 for any title), the
pools bound as storage buffers are imported by themselves, and reads in
them use the import; everything else is still copied. One frame in 30
minutes still showed grey slabs: a 144 KB storage pool freed between
matches and made again larger at the same address kept its old, smaller
import ("no import covers it"); a larger pool now replaces it.
After: 30 minutes on the Deck, nine stages, every screenshot right,
57.7 fps median (p10 48). On the PC with SWRC_NO_HOST_IMPORT=1 two
matches right. ACNH and Shield on the PC unchanged (30 fps, both exit 0);
neither sets it, so the Deck runs them as before.
### Steam Deck (6 December)

First run on the Deck: master's sources built in the distrobox container,
game.so compiled there (155 C files, 513 MB, 725 s on the Deck's 4
cores), 6.0 GB copied over (romfs.bin, the recomp's C, fonts, a save).
Headless, update 1.3.0:
- Boot to the controller screen and Start / Assist Mode: 60 fps (deck1).
- New game, the opening on Bowser's airship whole: 57-60 fps (deck2).
- The after_cappy save, Cap Kingdom: 52-55 fps at ~1,080 draws a frame
  (60 on the PC); loads dip to 27-36. The "Throw Cap" guide clip plays:
  "[movie] configure 480x544: H.264 with libavcodec 62" and pictures right
  way up (deck3). No crash or stall in 10,400 frames.
- The save was found only once copied to the Deck's own user folder
  (user_930fec..., the PC's is user_7377...): a save carried by hand
  between machines lands under the wrong user. Not changed here.
Odyssey is in Homeport's SUPPORTED list from today, tested with update
1.3.0.

### Two players (6 December, PC)

Headless from after_cappy with SWRC_PLAYERS=2, driven live (run p2a):
the title offers "Resume 2P"; "Play as a Team" calls the controller
applet (0xc) for 2-2 players, which the built-in one answers, and the
Cap Kingdom loads in Two-Player Mode (the 2P marker over Mario). Player
2's Y throws Cappy and their stick steers him (off screen and back) with
Mario standing still; with player 1 walking Mario at the same time,
player 2 throws Cappy the other way. Not tried: Joy-Con pairs held
sideways, motion throws, a whole level.

### Steam Deck tuning (6 December)

Cap Kingdom from after_cappy, 3,600 frames, per-120-frame fps from frame
1500 (smo_ab.sh on the Deck):
- Handheld 1x (the Deck default) and docked 1x: 53-60, falling to 53-55.
  The GPU thread: submits 13-14 ms (GPU waits 4.5, draw recording 5).
- 0.75x: 60 locked after the arrival, docked and handheld; 0.85x: 54-59.
- Handheld at 0.75x (960x540) breaks the picture: the ground dark and
  speckled (cmp/sheet.png). Docked at 0.75x (1200x675) is right.
- A cap at 30 is no way out: the game's logic runs per frame.
So quirks.rs: Odyssey on a Steam Deck is told it is docked and draws at
0.75x the chosen resolution (SWRC_SMO_DECK_FULL=1: off).
While a guide clip played, frames fell to 44-58 with the GPU thread at
12 ms: perf showed movie-decode (libavcodec, software) at 11% of all
samples. The decode thread now runs at nice 10 on Linux. Result (nice1,
nice2): 60.0 +-0.5 in every window from frame 1920 to 3600, both runs.
Left: the first ~6 s after arriving in the kingdom (the autosave and the
scene starting) run 42-51 with submits at 11.7 ms: the game's own work,
not the GPU thread. Not looked into.

# Pokémon Violet (01008F6008C5E000)

Bring-up on the cartridge's 1.0.0 with the 4.0.0 update (v786432, 5.2 GB),
started 10 December 2026, following docs/process.md.

## Leaned on

- nxnative (github.com/seedds/nxnative, dm/games/01008F6008C5E000 and
  Scarlet's 0100A3D008C5C000; MIT): a static recompilation of 1.0.0 for
  Apple devices, playable to the bedroom. Its notes on memory (the 12 GB
  StandardAllocator, the SDK's 1 GB alignment, maps failing past the
  application pool) and on Trinity's rendezvous race are the main source.
- PokeV-Recomp (github.com/didslima/PokeV-Recomp; MIT) and KarPur
  (github.com/Grunttanamo/KarPur; MIT, discontinued): Windows
  recompilations of 4.0.0. Their histories list btm:u / BLE, bcat, the
  16-byte NVNtextureView and a jump table in a split function.
- Pokémon Shield (this project's first game) for the SDK services.

## Triage

- Dump: XCI 1.0.0 (7.1 GB) plus the 4.0.0 update NSP. Modules rtld, main
  (34 MB compressed, 52 MB of code), subsdk0 (the movie module), sdk;
  NintendoSDK 13.3. Main's build ID 709BFD66115298640155FCC4979DBA151C7CC79A
  (PokeV-Recomp's Violet 4.0.0).
- 236,060 functions, 26.9 M instructions, 99.99% translated (2 SIMD scalar
  and 18 SIMD vector gaps; 1,218 unallocated encodings: data in text),
  32,528 unresolved `br`, no suspect jump tables. Recomp 56 s, 495 C files,
  2.2 GB, peak about 4.6 GB.
- Memory: nninitStartup sets up a StandardAllocator over a 12 GB address
  region (AllocateAddressRegion, aligned by the SDK to 1 GB), which the
  console's 64 GB alias region holds. The NPDM asks for a 16 MB system
  resource (VAMM), whose alias region was 8 GB here: Scarlet and Violet get
  16 GB (quirks::vamm_alias_size). The application pool still bounds what
  is committed.
- Trinity's per-frame rendezvous (nxnative issue #1250): the completer at
  main+0x2d0010c stores the release flag with a plain `strb`, then reads the
  main thread's state with `ldar`. x86 lets that store pass the load, as
  Apple cores did (a frozen picture with sound going on). An instruction
  patch (hooks.rs, by build ID) puts a `dmb ish` between them.
- Services the start-up asks for that Shield doesn't: `btm:u` (GetCore,
  then IBtmUserCore's BLE events and their "acquired" bools; command ids
  from libnx btmu.c) and `bt`. Added in services/sdk.rs.
- Transform feedback: SV skins its characters on the GPU with it (KarPur,
  nxnative), and the runtime had none. Added as Ryujinx does it without host
  support: the translator (vendored Ryujinx, `QueryHostSupportsTransformFeedback`
  false) has the vertex shader store its captured outputs into four storage
  buffers at the support buffer's TfeOffset; nvn/draw.rs binds the title's
  feedback buffers there, keeps the write positions between draws and writes
  the counts into the control buffer at End/Pause (our own layout, read
  back by Resume and DrawTransformFeedback). The layout comes from the
  program's control section, as KarPur decoded it on Violet 4.0.0: u16
  strides at +0x6dc, the buffer count at +0x6ec, per buffer b and output j
  the generic output at +0xdc + 0x80 b + j, the first component at
  +0x2dc + ... and the component count at +0x4dc + .... Only Scarlet and
  Violet turn it on (quirks.rs, SWRC_SV_NO_FEEDBACK=1 off); other games keep
  the ops recorded but not executed. Built, not yet seen working: no frame
  has been drawn yet.

## First boots: the SDK heap breaks during start-up

The module builds (570 MB) and runs through nninitStartup, the C++ static
constructors and into nnMain's graphics set-up (NVN device, the three
memory pools, the texture and sampler pools), then stops before the first
frame, in the SDK heap:

- usually an access violation in `TlsHeapCache::AllocFuncAlgnMode0`
  (sdk, guest 0xd18def0) popping a free-list link that decodes to an
  unmapped address, sometimes `nnmem_nlib_debug_break` (the heap detecting
  corruption) or a null read in main (0x8c5ddc4); always on the main thread.
- The heap XORs its free-list links with a random key per cache. With
  `SWRC_ONE_CORE=1 SWRC_SEED=1` the run is deterministic (same crash, same
  addresses); other seeds give other crash variants.
- What goes wrong (seed 1): the class-4 list head of the main thread's
  cache (cache 0xb17624000, head at +0x80) gets its low 32 bits replaced by
  1 (0xced48f50d35220b3 -> 0xced48f5000000001) during the graphics
  set-up: the poll sees it after 0x9082e18 (sampler set-up) is
  entered and before it calls 0x9083060, i.e. in its first lines or the
  NVN builder calls they make (the poll thread may lag a little). The next
  allocation of that class decodes it to a wild address.
- The write is not seen by the page-protection watchpoint, no NVN call
  changes the word (checked around each call), and the Unicorn
  differential test of the 4,410 functions the main thread calls at
  start-up (first call each) shows no mismatch that explains it (the six it
  reports are timer reads, host pointers and lazily-built tables). Not
  caused by the alias size (32 GB: same), the memory limit (the
  application pool's 0xCD500000, as nxnative: same), fast HLE copies,
  emulated cores or transform feedback.
- Next: find the writer. SWRC_POLL marks the change inside the call trace;
  narrowing 0x9082e18's own code (and whatever it calls that the trace
  doesn't show: host functions, svcs) to the instruction is the next step,
  e.g. by single-stepping it in Unicorn against the native run, or a poll
  that stops the main thread at the change and prints its host context.

## First frames: the language screen and the opening (10 December)

- The heap corruption was ours: `nvnSamplerInitialize` wrote a word at
  sampler+0x40. NVNsampler is 0x40 bytes and Violet allocates exactly that
  from the SDK heap, so the word landed on the next free block's encoded
  link (the free-list head then took it on the next pop). Found with
  `SWRC_POLL_STOP` (who is running when the head changes: the allocator,
  a legitimate pop) and a watch on the popped block (written by host code
  called from guest 0x8c0bf40: nvnSamplerInitialize). The write is gone.
- svcGetInfo 20 is UserExceptionContextAddress (it returned the system
  resource size): nn::os::SetDyingMessageRegion writes at +0x1c0. Now a
  0x200-byte TLS slot.
- The guest main thread runs on the process's main thread: swrc.exe now
  reserves 64 MB of stack (1 MB overflowed).
- Multi-core stall at start-up with no frame: a lock made of a 16-byte
  pair (`ldaxp/stxp`, main 0x8c1e7a0) was taken by two threads, since STXP
  of a pair was two plain stores. It is a cmpxchg16b now (shared
  recompiler runtime: other games get it at their next module build).
- `nn::hid::GetVibrationDeviceHandles` aborted: the game passes
  GetNpadStyleSet's result, which must be one style (the single-style
  quirk, as Smash).
- Lua 5.4: luaV_execute ends each opcode handler with its own computed
  goto through the 83-entry opcode table at main+0x4383398. Unresolved,
  every Lua instruction became a nested host call and the host stack
  overflowed. `games/01008f6008c5e000.recomp.toml` gives all 79 dispatch
  sites the table (four have an instruction scheduled between the `ldr`
  and the `br`; the first try missed them and still overflowed, through
  split copies of the handlers). The stack-overflow report (host frames
  by recompiled function, outermost frames) found both.
- With that: the language screen at 30 fps. Past it, a use after free in
  the texture unpack jobs (a 3D texture's re-sliced copy was borrowed by
  the async jobs), and the final picture was one triangle of streaks:
  unbound storage buffers shared the zero buffer that unbound uniform
  buffers read, the game's shaders write through unbound ones, and the
  full-screen pass adds the driver constant c0[0x640] (unbound) to the
  vertex id. Storage has its own sink now; the opening (the Uva Academy
  classroom) draws right.
- The Lua file (swrc_funcs_2.c) builds without optimisation (over 20
  minutes at /O2): the interpreter is slow until that is split or tuned.

## The world was black: a table drawn into 32 layers (10 December)

After the opening's classroom the game draws its world (the flyover of
Paldea, then the field) and the picture went black, the Adventure Guide's
menus drawn over it. Indexed indirect draws (DrawElementsIndirect) and
single transform feedback buffer binds were recorded but not executed;
they run now, but the picture stayed black. A render target dump showed
the world lit and right in its HDR target; tone mapping wrote black. Its
output is a lookup in a 32x32x32 colour grading table (a 3D texture)
which the game draws in one draw of 32 instances, the vertex shader
writing gl_Layer. Passes rendered one layer, so every slice but the first
was lost and the lookup read zero. A 3D or array texture bound as a
render target without a layer chosen (the view's layer flag clear) now
renders as a layered pass (2D array attachment view, RenderingInfo
layerCount; clears cover every layer). Scoped to Scarlet/Violet for now
(quirks.rs, `vk::set_layered_targets`; SWRC_LAYERED=1 for any game,
SWRC_NO_LAYERED=1 off): Odyssey draws its 8x8x8 table "in one draw into
eight layers" too and may want it, after a boot test. With it the
opening plays lit and coloured to the field.
Open: some character and floor textures show a fine moiré pattern.

## Moiré stripes: a stencil bit read from the depth (11 December)

Fine stripes over every lit surface (horizontal on the floor, diagonal on
the walls, mazes on characters and Pokémon); albedo and normals clean.
Skipping the shadow pass (SWRC_SKIP) left them, so not shadows. The
deferred lighting pass (ps_ddb49774) starts with
`texelFetch(stencil).x`, `floatBitsToUint`, bit 6: discard. Its texture
is the depth buffer (D24S8) through a view set to
NVN_TEXTURE_DEPTH_STENCIL_MODE_STENCIL, which the runtime ignored: it was
sampled as depth, and bit 6 of the depth's float bits flips along depth
contours, so lighting was dropped in bands. The descriptor now carries
the view's (or builder's) depth/stencil mode and such a texture is
sampled through a stencil-aspect view (the stencil in .x, as the console
returns it). Per game for now (quirks.rs; SWRC_STENCIL_VIEWS=1 for any
game, SWRC_NO_STENCIL_VIEWS=1 off). Before and after:
docs/games/violet/bedroom_stencil_before.jpg, bedroom_stencil_after.jpg.

## The Lua interpreter, 253 times over (11 December)

swrc_funcs_2.c was 151 MB and built without optimisation (over 20 minutes
at /O2). It held 253 functions of ~5,000 lines each: whole copies of
luaV_execute. Every handler address in the opcode table (a code pointer in
rodata) and every compact-switch base inside the handlers (`adr`) was taken
as a function start, and through the computed gotos each such function
reached the whole interpreter. One more copy came from luaV_finishOp,
whose byte-table switch was read past its 60 entries into luaV_execute.
A new recompile setting, `inline = [[start, end]]` (config.rs), names
code entered only through its own function's branches: weak starts
there (data pointers, `adr` targets) are dropped, strong ones (symbols,
`bl` targets, landing pads) kept. Violet's file sets it for luaV_execute
(0x8045154-0x8049728) and gives luaV_finishOp's switch its six real
targets. Other games' recompiles are unchanged (no `inline` in theirs).
- 235,973 functions (-403), 1.04 M fewer instructions; swrc_funcs_2.c
  6.1 MB, built at /O2 in seconds; game.dll 569 MB (was 659).
- Same bedroom run (1,210 frames from the lg4 save) under SWRC_PROFILE:
  the main game thread's samples in luaV_execute 3,952 self / 8,777
  inclusive before, 555 / 1,676 after; its busy samples 10,586 -> 3,349.
- Note: the test game folder had no meta.json, so `swrc recomp` needs
  `--config games/01008f6008c5e000.recomp.toml` there (without it the
  Lua tables are missing and the start-up overflows the stack).

## Images written by draws; the last two "not executed" commands (11 December)

Two draws a frame were skipped ("Image { slot: 33 } bindings are not
supported yet"): the screen-space reflections' hash pass. A pixel shader
clears an R32_UINT 480x270 image with imageStore, a second fills it with
imageAtomicMax (each pixel above the reflection plane writes its packed
position at its mirrored one), and the resolve samples it. Images were
neither tracked nor bound. Now:
- nvnCommandBufferBindImage(s) are kept per stage (16 slots; the shader
  finds image slot n at driver-bank byte 0x120 + 8n, translator slot
  32 + n: Violet binds slot 1).
- Draws and dispatches bind them as storage images (a view of the first
  level, identity swizzle, GENERAL layout); a written image is the GPU's
  from then on (rendered, read back when asked) and gets a barrier before
  its next use.
- Colour images are made with storage usage where the format allows.
  Storage usage can cost colour compression on some GPUs (AMD's DCC), so
  all of this is per game: Scarlet/Violet (quirks.rs;
  SWRC_STORAGE_IMAGES=1 for any game, SWRC_NO_STORAGE_IMAGES=1 off).
- Checked by filling the image with 0x1234 before the clear pass
  (a temporary probe): the pass's imageStore leaves 0 everywhere, and with
  the clear skipped the fill survives. In the bedroom and the house
  cutscene the atomic pass writes nothing (every pixel is under the
  plane, or no plane is set), so no reflection was seen yet: to look at
  near water.
- nvnCommandBufferSetConservativeRasterDilate is accepted as a no-op
  (conservative rasterisation is not done; the enable already was), and
  nvnCommandBufferResetCounter of counters other than samples passed is a
  no-op (they are not counted). Both only stop the log line for any game.
Bedroom at 30 fps as before (submits 3.4 ms); a new game to frame 9,000
with and without the images looks the same.

## Character creation is there (11 December)

It is a preset picker, "Choose a look for yourself" (eight looks), right
after the language. A pressed every 3 s takes the default look before a
screenshot catches it, which is why earlier runs went straight to the
enrolment form. Scripted input drives it like a pad: with
`SWRC_PRESS=A:620-622/1;LEFT:900-1000/30;UP:1050-1060/30;A:1150-1152/1;A:1400-1402/1`
the cursor moves to another look, "Are you ready to start the game with
these settings?" (Ready / Change hairstyle / Change look) comes up, and
Ready leads to the enrolment form at 30 fps (docs/games/violet/new_game_*.jpg).
No live-style input needed.

Bedroom at frame 1,200 with storage images off and on:
docs/games/violet/bedroom_images_off.jpg, bedroom_images_on.jpg (mean
difference 0.3/255: the SSR hash pass runs but finds nothing to reflect
there).

## Out of the house and into the open world (13 December)
- Docked, menus took the controller but the player stood still (up
  alone moved a step): Scarlet/Violet walk with the Handheld npad's stick.
  Handheld mode worked because it fills that npad too. A quirk keeps the
  Handheld npad connected with player 1's input when docked
  (input::handheld_when_docked). Filling the Joy-Con pair's lifo did nothing.
- Two instruction gaps stopped the story: `fcvtas v.4s` at the foot of
  the stairs (0xb3052a4) and `clz v.2s` walking out of the front door
  (0x8bb9ea4). The lifter now has vector and scalar FCVT{N,M,P,A}{S,U}
  and vector CLZ/CLS; the module's other "unimplemented" words are data.
- Outdoors, characters and props were see-through, with the ground's
  colours on them. The surface (G-buffer) pass draws them a second time
  over a depth pre-pass with depth EQUAL and writes off; the runtime
  loosens that to LESS_OR_EQUAL (Animal Crossing's ground), which is the
  wrong way for reversed depth (these games test GREATER). With the
  quirk, a loosened EQUAL follows the direction of the last depth-writing
  draw (GREATER_OR_EQUAL here). Other games keep LESS_OR_EQUAL.
- Debugging aid: the target dump (live DUMP) also writes each
  depth/stencil image's stencil (stencil_*.u8 and a picture of the low
  three bits), and the draw log prints the stencil reference and masks.
- Story reached, docked, at 30 fps: downstairs, Mom in the kitchen,
  Director Clavell's visit, bag and hat, the three starters outside, the
  open world (docs/games/violet/ready-for-school.jpg, open-world-path.jpg).

## Link's Awakening on the Deck: BowWow and the lighting (13 December)

- BowWow drew only his chain on the Deck. Where guest memory is copied
  (AMD on Linux), the compute shader that skins him wrote into a copy the
  draw never read. Link's Awakening now imports the pools the GPU writes,
  as Smash does (quirks.rs; `SWRC_NO_HOST_IMPORT=1` reproduces it on a PC).
- Dim scene with a pale band along the bottom 64 pixels, on PC and Deck
  alike. The game lights the screen in 64-pixel tiles: a compute shader
  (cs_7f28daf6a81f8e000aad9313, 30x17 groups) writes each tile's light
  list at row * groups.x + column, reading groups.x from NVN's compute
  driver constants at 0x200 (gl_NumWorkGroups x, y, z). We left it 0, so
  every row of tiles wrote row 0 and only the bottom row (lower-left
  origin) found its lights. compute_c0 now fills 0x200. Skipping the
  shadow pass brightened the scene but kept the band, which ruled
  shadows out. Before/after: the beach is sunlit with shadows under the
  palms.
- Survey of the other driver constants (SPIR-V access chains on c0 in
  every prepared game's cache): compute shaders read only 0x200 and the
  buffer descriptors at 0x210/0x310, all filled. Graphics stages get no
  c0; what they read is descriptor addresses (consistent at 0, the
  translator binds the buffers) and, in Violet/ACNH/Odyssey vertex
  shaders, a base vertex/instance at 0x610/0x640 added to
  gl_VertexIndex, which already includes it in Vulkan, so 0 is right.
- tools/compare_builds.py boots every prepared game on two runtimes and
  writes old | new frames side by side. With it: Shield, ACNH 3.0.3,
  Smash, Odyssey and Violet the same before and after (movies caught at
  other moments aside).
- Deck-mode profile of the beach on the PC (SWRC_NO_HOST_IMPORT=1): 421
  draws, 44 passes a frame; the command replay thread is busy ~40%,
  nearly all of it inside the Vulkan driver, so speeding it up for the
  Deck needs a profile there (perf on RADV), not on the PC.

## Steam Deck: Violet, movies, profiling (13 December, evening)

- Violet prepared for the Deck with the C compiled on the PC (`swrc
  compile-helper` on the PC, SWRC_HELPER/_ID/_SECRET on the Deck): the
  Deck recompiled in 98 s, the PC compiled 495 files, the Deck linked
  game.so (606 MB); about 15 minutes in all instead of 6-8 hours.
- Violet's characters were invisible on the Deck (copied guest memory:
  the GPU's writes to their storage buffers were lost). Scarlet/Violet
  import the pools the GPU writes, as LA and Smash do.
- Music cut-outs reported in Violet on the PC (busier scenes,
  cutscenes): `voices run dry` 1-2 per 10 s. Not reproduced headless.
  Large IStorage reads now run with the kernel lock released (they held
  every other thread's system calls). Note: ACNH counts ~210 dry voices
  per 10 s all the time outside its movie, so the counter alone is not
  proof of an audible gap.
- ACNH's flight movie on the Deck: 30 fps for its whole 64 s with libvpx
  SIMD, no audio gaps in it (the old "slow, hitches" report is fixed).
- Link's Awakening's intro on the Deck ran ~40 fps: `perf record -e
  cpu-clock:u -g -p <swrc pid>` (plain cycles gave no samples) showed
  each movie frame waiting for the whole GPU queue (drain, ~6 ms) and
  the upload unpacking the guest bytes just packed (four unpack
  threads). Movie frames now go to the GPU queue as a job, from their
  rows: 60 fps.
- Violet's open world on the Deck: 27 fps docked (GPU-bound, ~12 ms GPU
  waits a frame, CPU threads not saturated), 30 fps (full) in handheld
  mode, which is how the Deck plays it. The Vulkan recording worker
  spins on try_recv (~5% of samples), a small CPU saving left to take.
- Deck: long jobs started over ssh die with the session (logind); run
  them with `systemd-run --user --unit=... --collect`.

## Pokémon Scarlet (14 December, night)

- Scarlet 4.0.0 (update v786432 + the New Uniform Set DLC) extracted from
  the cartridge dump. Its main is Violet 4.0.0's but for 25 bytes: one
  instruction at main+0x149c9c8 (a version flag, `mov w1, #0` against
  `#1`) and the build ID (421C5411...). Violet's recompile settings (Lua
  jump tables, the luaV_execute inline range) and its rendezvous patch
  now apply to Scarlet's build ID too; the runtime quirks already took
  both title ids.
- Built from a copy of Violet's compiled folder: `swrc recomp` rewrote
  one of 495 C files and `swrc build` relinked in 12 s (Deck: 37 s).
  The generated swrc_runtime.h differed only in line endings (a Windows
  checkout embeds CRLF), which alone would have made every object stale;
  Violet's copy was put back.
- Checked on the PC: the language screen, the look picker, the opening
  (Naranja Academy, the bedroom, walking); Violet's open-world save
  loads in Scarlet (copied under Scarlet's title id) and 30 minutes of
  walking there ran at 30 fps without a crash. The DLC is found. On the
  Deck (handheld): a new game and the open world at 30 fps; added to
  its Steam library.

## Smash Ultimate online (14 December)

- Quickplay and Battle Arenas work between two copies through swrc-server
  (branch smash-online, merged). Quickplay: AutoMatchmakeWithParam_Postpone
  (109.40) joins an open session of the same game mode with room, else
  opens one; the data store calls the game makes around a match get the
  answers it expects (fighter records for GSP, now kept in the server's
  store.json so they survive a restart). Full matches, results, GSP and
  prizes checked.
- Battle Arenas needed no server change: a player carries their token into
  the ring, then the host starts. "Could not begin the battle" is the
  game's own idle rule (a player let the fighter-confirm timer run out and
  was moved to the waiting area). The host leaving shuts the arena down.
- The game's penalty for leaving matches (kept in the save, timed by the
  game clock) clears with SWRC_DAYS=n.
- New stages reached code the recompile had missed (two functions, from a
  Quickplay stage and the title's demo battle); learned_functions.txt and
  an incremental rebuild added them (10 C files, relinked in about two
  minutes, the generated swrc_runtime.h kept as before so the other 1,790
  objects stayed valid).

# Violet's movie sound, faster vector code, missed switches (14 December)

- Violet's opening movie (Bink 2, decoded by the game on the CPU) lost its
  sound for 0.75 s at a time: clang kept the big generic vector helpers
  (swrc_vint3 and others) out of line, so each NEON integer instruction
  ran a switch and a loop over lanes, and heavy frames took 40-100 ms.
  SWRC_INLINE now forces them inline at full optimisation. PC: 3-6 cuts
  per movie to none, decode threads from 55-70% busy to under 20%. Steam
  Deck, handheld: 38 cuts to none, 30 fps. Docked on the Deck the GPU
  limits the movie to 14 fps and the sound still cuts.
- The profiler names the nearest listed function: a static helper left out
  of line is blamed on its neighbour. Check the offset against game.map.
- Games get this when they are recompiled (swrc build alone keeps the
  folder's old swrc_runtime.h).
- Smash: nine switches had no table, or another path's, because clang
  moves table addresses between registers in very large functions. All are
  found now. A map of the text against the generated C shows no missed
  switch code left in the main program.
- Smash rebuilt in full with the fixed tables and helpers (15 December): a
  four-player match at 60 fps, the title demo all the way round, and an
  online match against the old build, which agreed on the result.
- Game tests beside a Smash build ran the PC out of memory: compilers
  crashed and their files were rebuilt without optimisation. Look for
  "compiler crashed" and "lighter optimisation" in a build's output,
  delete those object files and build again with SWRC_BUILD_JOBS=8 and
  SWRC_COMPILE_SLOW_SECS=900 (one file of 1,799 still needed /O1).

# Kirby and the Forgotten Land (01004D300C5AE000)

- Base game 1.0.0. Four modules, 6.6 million instructions, 99.98%
  supported, no suspect switches.
- Compile about 17 minutes (the PC); the Deck builds its own game.so.
- Three quirks got it from black to right (quirks.rs): one controller style
  at a time (GetVibrationDeviceHandles aborts on a set of several), storage
  images (two 80x45 fog volumes written by compute; without them every 3D
  scene is black), and vertex inputs with no attribute reading 0, 0, 0, 1:
  its materials multiply by the vertex colour's w also for meshes without
  one, so the world map's trees were black. (Animal Crossing got all zeros
  for the same case in 69c39d2, and keeps them.)
- Steam Deck only: garbage 4x4 and 8x8 tiles around bright and moving
  things. Clean with RADV_DEBUG=nodcc. The tone mapping (and the lighting)
  samples the target it draws into, undefined without a copy: AMD reads
  half-compressed tiles, NVIDIA happens to read the picture.
  vk::set_self_reads: such draws sample a copy made just before them.
  Storage usage on every target was suspected first and is not the cause
  (tested: tiles remain without it); kept to the images that need it.
- Speed: 60 fps movies and 30 fps play on both, the Deck handheld and
  docked (docked GPU wait 11.5 of 33 ms on the world map).
- Each run ends with "the game did not exit when asked; stopping it": not
  looked into.
- Two-hour soak on the Deck (216,000 frames of random input, mostly Waddle
  Dee Town and the world map): clean exit, 1 of 1,801 readings under 29 fps
  (28.1). With this runtime Shield and Animal Crossing boot on the PC and
  the Deck, Violet on the Deck, all at 30 fps.
- First start (16 December): buttons without a label until selected. The
  label is drawn once into a picture of its own (432x110, one frame) and
  kept; with no shaders cached its draw was skipped. Draws into a small
  colour target wait for their shaders and pipelines now, in every title,
  for the first 8 frames it is drawn in (pipeline::RecentTargets).
- A draw that waits could translate a shader while a background translator
  did the same; both wrote the same files, one failed, and that shader was
  missing for the rest of the run (1 cold start in 8: a blue menu). Each
  translation has its own folder now, and its files are moved in whole.
- "Use", at the online question, asked again for ever. It is not nifm: the
  game shows an agreement page (applet 0x17, agreement.htdocs) and reads
  ?ret=Yes, No or Cancel from the page's last address. No and Cancel ask
  again, so a closed page loops. Only the player can accept it (the save
  keeps the choice), so it stays closed, and a message over the picture
  says to choose Do Not Use (applet::set_page_notice, menu_ui::notify: five
  seconds, input goes on). Only pages listed in quirks.rs get one: Smash
  opens a page by itself at its first menu.

# Pokémon Sword, and two old Shield faults (15 December)

- Sword 1.3.2 with both expansions booted first time with Shield's quirks:
  313 C files, 14 minutes to compile on the PC (swrc_funcs_4.c and _11.c
  each past five minutes, then built with lighter optimisation). A Shield
  save copied under Sword's title id loads, which skips the opening.
- Docked, Sword and Shield pressed buttons by themselves (the map opened,
  pages turned, the game saved) and ignored the controller: since 4
  December the Handheld npad was disconnected when docked, and these games
  take input from it, reading a state the SDK never filled. It stays
  connected for them now (handheld_when_docked, as Scarlet/Violet). Every
  Shield boot check since had shown the map; only its frame rate was read.
  Look at the pictures.
- Grass and leaves were drawn as solid cards: the depth pre-pass cuts the
  shape and the colour pass, depth EQUAL, relies on it. EQUAL loosened to
  LESS_OR_EQUAL (3 December, for Animal Crossing's ground) drew the whole
  card wherever something lay behind it. Sword/Shield keep EQUAL exact.
- On the Deck Sword compiles in 41 minutes; docked and handheld both hold
  30 fps, with the grass right in Sword and Shield. Animal Crossing and
  Shield boot checks passed on both machines, pictures read. Half an hour
  of mixed input on Windows ran clean (two windows of 450 under 29 fps),
  from the Weald to Postwick. The opening plays in English; four minutes
  of its sound had no holes.

# Super Mario 3D World + Bowser's Fury (15 December)

- 1.2.2 booted first time: 126 C files, 157 seconds to compile on the PC,
  568 on the Deck. 60 fps on both, docked and handheld, in both modes.
- Bowser's Fury's world was black behind the score: its colour grading
  table (8x8x8) is drawn once, as the world loads, and that draw was
  skipped while its pipeline was made in the background. Its draws wait
  now (set_draws_wait, as Super Mario Odyssey). SWRC_DUMP_TARGETS showed
  it: lit picture right, final composite black.
- Handheld showed the corner of the picture: no window crop is set, but
  the game scales its 1280x720 picture to the whole 1920x1080 window
  texture (Link's Awakening draws into the corner). set_whole_window.
- One player joins with L+R at the character select.
- Shield moved from 1.0.0 to 1.3.2 with both expansions, on the PC and the
  Deck. A 1.0.0 save loads, and is converted at the first save in the game.
- Two multi-gigabyte files each had one wrong byte, the same bit, after
  extraction from a network copy. The dumps themselves were right, and
  extracting again from a local copy gave the right file: compare the
  checksum of a romfs.bin after it is made or copied.
- Saving could hang for good on a busy CPU ("Saving...", or a dead menu):
  the save thread finishes the job before the main thread clears its done
  flag (guest 0x88d1550). 2 hangs in 9 saves held to two logical CPUs, none in 40
  with emulated cores, which it uses now.
- The same skipped-table fault in Animal Crossing: with an empty shader
  cache the new-game opening was black behind the text, on the PC and the
  Deck, since at least 9 December. Boot checks with a save or a warm cache
  never showed it. Draws into 3D, layered and cube targets up to 256x256
  wait for their shaders in every title now (pipeline::set_table_bound),
  also when the program was bound before the targets.

# The Legend of Zelda: Echoes of Wisdom (01008CF01BAAC000)

- Update 1.1.0 on the base game. 326,516 functions, 22.6 million
  instructions, 99.99% supported, no suspect switches; 542 C files, 18
  minutes to compile with 8 jobs.
- Its RomFS is stored compressed inside the NCA (LZ4 blocks behind a bucket
  tree, fs header 0x178): 5.7 GB stored, 8.0 GB expanded. The extractor
  failed with "failed to fill whole buffer" although every block matched its
  hash; formats/compressed.rs expands such sections now.
- Crash on frame 2 in nn::mem's allocator: nvnTextureGetZCullStorageSize
  returned 0 and the game allocates what it says. Any size above 0 will do;
  saving and restoring the data are no-ops.
- Storage images (compute writes the light grids), stencil views (the rifts).
- Link's hearts were missing, everything else right: their mask is RGB565,
  which NVIDIA samples but does not render to (B5G6R5). Every colour image
  was asked for with render usage, so the whole texture failed and the draw
  with it. Such formats are made for sampling only now, in every game.
- Objects are black (a crate) or absent for a moment the first time they are
  seen, while their shader is translated. `swrc shaders` does not read the
  standalone .bfsha files this game keeps its shaders in.
- Speed: cut scenes 60 fps, play 30: the game chooses that by itself (a
  frame over 1/60 s switches it to every second refresh). Submits take 2 to
  5 ms, so 60 may be possible; its speed follows its frame rate, so that
  needs a patch to the game's own limit.
- Played from a new game to the first echo, pictures read throughout. Link's
  health was held up in memory for the Ganon fight by the test rig.

On the Deck: compiled there in an hour; Hyrule Castle Town (handheld and
docked), the cell after the first echo and a new game all hold 30 fps in
play and 60 in menus, with right pictures.

# Homeport's window flashed black on Windows (15 December)

NVIDIA's OpenGL driver showed frames before they were drawn: about one
black frame a second, more with the mouse moving (egui redraws on every
move). Captures of the idle window miss it; capture while it redraws.
Windows now draws the window with DirectX 12 (eframe's wgpu renderer;
WGPU_BACKEND picks another): no flashes in 18 s.

Sword and Shield, and Scarlet and Violet, share a block in the list
(games::PAIRS). The list read every game's folder on each redraw; now
once a second.

# Mario Tennis Aces (0100BDE00862A000)

- 3.1.0: 75,721 functions, 5.5 million instructions. The first build was 756 MB
  of C: container functions end in a throw that never returns, right before the
  next function, and each was lifted with everything after it. A call followed
  by a known function start ends the function now (end_at_starts, per title):
  469 MB, and no file left unoptimised on the Deck.
- The movies need the SDK 4 decoder's methods one by one (movie.rs, METHODS).
- Courts and map were black: the finished picture is sRGB, the next pass reads
  the same memory as plain RGBA8 (format aliases).
- A grid pattern over the map: the shadow map is rendered as a 2D texture and
  sampled as an array of one layer, which made a second, blank image. Both are
  one surface now, in every title.
- Old strips at the right and bottom of a match: dynamic resolution. The last
  pass binds a full size depth buffer over the memory of the smaller scene
  depth it samples, and lost it to that texture (restore_depth).
- The map draws one tessellated effect. Its mode is kept as OpenGL enums (read
  as isolines before), and its pipeline has to wait for both tessellation
  stages: made with one while the other was still being translated, it crashed
  the NVIDIA driver about once in eight first visits.
- Played: the opening, the map, the first ruins' lessons, Free Play matches on
  hard, clay and grass; a save reloaded; handheld with an empty shader cache.
  On the Deck a handheld match holds 60 with short dips as shaders are made.

# Mario Golf: Super Rush (0100C9C00E25C000)

- 4.0.0, Mario Tennis Aces' engine. The game's own code is an NRO, but not in
  its data archive: nnMain unpacks it from three masked, packed pieces in
  main's data, and the RomFS only has its NRR. `swrc nros` does the same
  (swrc-formats packed_nro.rs) into the `nro` folder beside the ExeFS.
  87,392 functions, 594 MB of C.
- The ground is tessellated: the stages had to be named right, their outputs
  written as memory and the modes read from OpenGL enums (tools/xlate,
  shader.rs).
- Everything followed a stale uniform: the game moves its uniform buffers
  around a ring by writing the offset at +0x18 of the NVN buffer itself. The
  address is worked out from it now, in every title.
- The computer's players hit 80 yards and gave up: every place was out of
  bounds. The game draws a map of a hole's surfaces into a linear image and
  reads it on the CPU; such targets (small ones) are written back now.
- The minimap was empty: 16 bytes of a 32-byte block are bound, the rest is
  read all the same (set_storage_past_size).

## Mario Golf on the Steam Deck: blur, Golf Adventure, polls (19 December)

- Players blurred and grainy in handheld mode: the game picks its render
  size from two GPU time stamps a frame, and those held the queue thread's
  clock (our recording, 12 to 20 ms). The course went down to 512x288
  (SWRC_SIZESTATS); with the GPU's own times (vk::counters, a Golf quirk now)
  it stays at 1280x720.
- Golf Adventure needs a Mii of the player's own, made in the Mii editor
  applet (0x12). The Mii database now holds one made from the Homeport
  profile playing (name, colour, look; services/mii.rs, a quirk), and the
  editor applet answers with it. Its face was black: the game compresses Mii
  masks to BC3 on the GPU by drawing into an RGBA32UI view of the same
  declared size (a quarter of it, one texel a block). Such views alias now
  and are copied block for block (target.rs `aliases`, `copy_blocks`).
- A new adventure stayed black after the Mii: its opening movie starts
  131.7 s into the file and the game takes frames without copying them,
  while our clock waited for a copy. For Golf the clock starts at the second
  frame taken (movie.rs, a quirk).
- Write polls took 11 to 15 ms a frame on a course (8.5 on the Deck): some
  22,000 small CPU textures (40x40 pairs) were listed and sorted for each
  of several polls a frame. Their spans are kept now and made again only
  when the images change (a signature of them): 4 ms a frame, the course at
  60 fps on the PC where it was 50 to 55.
- Course load ("Road ..." screen) on the Deck: 46 s at 2.6 fps in the
  user's log, the time in draw recording (shaders and pipelines made while
  draws wait) and texture loads (ASTC decoded on the CPU). On the PC with an
  empty shader cache the same load is about 9 s.

# Unicorn Overlord (010069401ADB8000)

- 1.05 with its two add-ons. No NROs; 72,731 functions, 447 MB of C. The
  scripts (AngelScript) call the game through a hand-written trampoline with
  computed jumps: four jump tables (games/010069401adb8000.recomp.toml).
- Every start stopped at "Load demo save data?": opening another title's save
  always worked here, with an empty one. The console says there is none
  (fs 1002), and for this title so do we (a quirk: other games look for other
  titles' saves too, and were only tested with empty ones).
- New Game wrote to address 0: the game cuts its graphics memory into 64 KB
  steps by GPU address, which here is the CPU's, and one pool was only 4 KB
  aligned. Its allocation sizes and alignment are patched (hooks.rs).
- It draws thousands of sprites a frame (3,500 on the first map, over 5,000
  zoomed in or in battle), so the cost of one draw sets the frame rate.
  SWRC_OPPROF showed 3.1-3.9 us in recording one: on Windows, whether page
  writes are tracked was looked up in the environment for every vertex and
  index buffer. Asked once, 1.4 us, in every game.
- It had no sound at all: it asks hwopus for a work buffer size with a command
  of SDK 16 (9, GetWorkBufferSizeForMultiStreamExEx) that was missing, got 0
  and opened no decoder. Opus of several streams is decoded now too (silence
  before); this game's has one, so that part is untested in a game.

# Breath of the Wild on the Steam Deck: the CPU side of drawing (17 December)

Handheld, 15 W, 1280x720 (the size it really draws at, SWRC_SIZESTATS), from
the outdoor save on the Great Plateau: about 3,000 draws, 172 passes. The GPU
needs 10 to 11 ms a frame; what missed 30 fps was our queue thread.

- It waited for the GPU to go idle whenever it ran out of jobs, 7.5 ms once a
  frame, while the next frame was already queued. It takes a new job meanwhile
  now (Backend::finish_done).
- Guest memory is copied on AMD under Linux, and every submission copied
  afresh: 224 uniform blocks bound as 64 KB (read at computed offsets; 432
  bytes of each in use, so only those are copied now), 14.7 MB a frame, and
  every mesh. Meshes' copies are kept until the kernel says their
  pages were written (vk/geometry.rs; the same userfaultfd watch the texture
  checks use). Asking mesh by mesh cost 18% of a core in the kernel; asking for
  all meshes of a 2 MB block at once, 9 to 13%.
- Uniform buffers read at constant offsets are copied only as far as the
  shader reads: the median shader reads 176 bytes.
- Pools the GPU writes are memory of the GPU's, mapped in place of the guest's
  pages (memory.rs `moved`), not imported: the kernel checked imported pages at
  every submission.
- The whole heap that way was tried and left out: Animal Crossing 35-39 fps
  against 35-36 with copies, for 200 barriers a frame instead of 71.

- Walking was slower than standing with the same draws: the game unmaps memory
  as it streams, and each time every texture and kept mesh counted as changed.
  memory.rs names the unmapped ranges now (`decommitted_since`).
- The ground images the game reads (its heights, its grass) made the queue
  thread wait for the whole GPU, 5.6 ms a frame. The completion thread writes
  them back.
- Handing a submission to the driver is half a millisecond; six a frame. The
  recording thread does it.
- `--profile dist` (one code unit, optimized as a whole): 1.2 ms a frame less on
  the queue thread. Building for newer processors (x86-64-v3) gained nothing.

Before and after, two runs each except where said:

| | before | after |
|---|---|---|
| Zelda 1.9.0, standing, with grass | 28.4 (one run) | 30.0, 30.0 (capped) |
| Zelda 1.9.0, walking circles, with grass | 25.0 (one run) | 28.5, 29.1 |
| Zelda 1.9.0, standing, without grass | 26.9 (one run) | 29.9, 30.0 (capped) |
| Animal Crossing 3.0.3 island, unpaced | 36, 36 | 48, 48 |
| Violet outdoors, unpaced | 44, 43 | 53, 54 |

(The rows with grass start from a build that had the first half of the above.)
With the fixes merged since, two more runs: standing 29.9 and 30.0, walking 28.4
and 28.6, turning the camera in place 28.3 and 29.0.

A run of 37,000 frames (22 minutes), walking small squares by the pines: 27.4 fps
on average, 24.5 in the slowest 120 frames, no lost GPU, no unknown command
handle, memory steady at 5.7 GB. So 30 holds standing, not yet walking.

In a real window on the Deck's own screen (one run): 30 standing, 28.4-29.9
walking small squares, 25-26 while the camera turned and 27-29 in the open view
it ended on. A window shows in Game Mode without Steam starting it once its
STEAM_GAME property holds an app id gamescope's base layer lists. Scripted
sticks (SWRC_PRESS) do nothing in a window: held keys do.

Tried and left out: the recording thread copying uniform buffers just before
the submission that reads them. It took about 0.8 ms a frame off the queue
thread (28.8 fps walking against 27.9 and 28.4). But the game writes memory that
draws not yet submitted still read: in 5,000 frames at least 83 of some 8
million copies no longer held the bytes they had at their draw. The copies stay
on the queue thread. Four fifths of the time goes to some 2,100 small ones a
frame.

Metroid Dread's first run there: title, file menu and first area at 60 fps.

Unicorn Overlord on the same Deck: title and first map 60 fps, 30 with a unit
picked (5,650 draws), 30 to 58 in battle. There the queue thread needs 13 ms
after the game's own threads are done, one after the other.

Walking still misses 30 now and then: the queue thread needs 26.5 ms of each
frame and the game waits for it. What is left is spread thin; copying uniform
data (about a tenth) is the largest piece.

A compile running beside the game halves these figures: check for one first.
The largest file of 1.9.0 (swrc_funcs_31) does not finish at -O1 in 15 minutes
on the Deck and was built without optimisation.

# Breath of the Wild: trees that turned into torn sheets (17 December)

About a minute after loading, a tree or rock coming into view was drawn with
another object's buffers. Recorded command lists were dropped past 60,000,
longest unused first, and this game keeps about 55,000 alive outdoors: what had
been out of view lost its lists, whose handles then ran what was recorded in
the same memory later.

- A list is only certainly dead when its command memory is recorded over.
  `Spans` (nvn/cmd.rs) finds those; past 60,000 they go, four at a time. A
  sweep in one go froze the game for 0.7 to 1.4 s.
- `SWRC_LISTS=N` starts the sweep at N. With N = 100, ten games (Shield, ACNH,
  Kirby, Golf, Tennis, Smash, 3D World, Odyssey, Echoes, Violet) lost no list
  and drew right.
- A pond that looks like a white sheet at dawn: the picture of the sky it
  reflects has a horizon 10 to 20 times brighter than the rest at that hour.
  Thought to be right; not seen at noon or beside a console.
- SWRC_DUMP_MIPS on a render target shows black smaller levels: only level 0
  is read back for the dump. Not a fault of the game's picture.

# Breath of the Wild: the long black start and the hitches when turning (19 December)

Measured on the PC, headless, from the outdoor save (time from start to the
first picture that is not black, the Nintendo logo):

- With a warm shader cache it came 5 s later than with none (15.3 s against
  10.2 s). The warm-up rebuilt the 8,400 pipelines of earlier runs, each under
  the GPU lock, and every submission of the game's first frames waited for one
  (130 to 530 ms a frame). Only the layout and modules are made under the lock
  now; the driver compile runs outside it, below the game in priority. Warm:
  8.0 s, the warm-up 2.0 s instead of 7.2 s.
- Until the game shows a picture that is not all black, the window shows the
  game's name and "Starting" with three dots lit in turn (display.rs,
  menu_ui::draw_loading), instead of a black window.
- Its shader control sections are 0x7d1 bytes; the bytes read after them
  are the next record, with addresses that differ from run to run for the
  shaders it streams in. Their keys changed every run: 35 to 70 shaders were
  translated again in each run, the draw waiting (it waits for its shaders:
  `set_draws_wait`), 30 to 130 ms each on a PC, most of them while the camera
  turned. They are trimmed for it as for Odyssey; a translation cached under
  the old key is taken over (renamed). A second run of the same spin
  translated nothing; slow frames (over 45 ms) in frames 1300-2200 of the
  spin: 77-183 before, 17 after.
- Left: after three frames over 31.7 ms it asks for a present interval of 3
  (20 frames a second) for a while, and its step per frame follows the
  interval. Capping the interval alone would run it fast; the decision in its
  code would have to change. Not done.
- Homeport's `--launch` (Steam) syncs saves with linked machines before it
  starts the game: 5 s on the Steam Deck in one launch seen, with nothing on
  screen.

# Pokémon Legends: Arceus (01001F5010DFA000)

- 1.1.1, Scarlet and Violet's engine on SDK 11.4.0; it starts from their
  settings (quirks.rs). Each was not tried on its own.
- Its start-up allocator reserves 32 GB of address space; the size is patched
  to 16 GB (hooks.rs), in a 24 GB alias region.
- The opening stopped at a switch whose table address is set above a loop,
  with another use of the register in between in the listing. With
  `follow_paths = true` in <id>.recomp.toml the recompiler looks for it along
  the branches that lead to the switch. Off for every other title: it changes
  which tables are found, and their builds were tested without it.
- The first menu opened with an empty shader cache was black behind: its one
  blurred copy of the scene (1920x1080, drawn once) was skipped while its
  shader was being made. Draws into pictures the size of the screen without a
  depth buffer wait for theirs in this title (SWRC_NO_SCREEN_PICTURES=1: off).
- Hard-edged teal and yellow patches on rocks and clothes are the game's own
  rim light: its lighting pass has those two colours as constants.
- Played: the opening, the beach, three catches, a save reloaded, the first
  walk into Jubilife Village. 30 fps up to the village.
- Jubilife Village ran at 14-20 fps. SWRC_GPUPROF: of 36-56 ms a frame, the
  gaps between 269 passes took 15-27. It skins its people in 207 transform
  feedback captures, and each ended the pass and put a full barrier after it.
  Captures in a row share one now, unless one uses memory an earlier one wrote
  (nvn/draw.rs sync_captures; this title only, SWRC_NO_CAPTURE_RUNS=1: off,
  SWRC_CAPTURELOG=1: what ended each run): 63 passes, 68 barriers, 22-30 fps
  beside other games and compiles.
- The same with the PC nearly quiet (one other game, 3-20% of the GPU): 30 fps
  in the village. Outside Galaxy Hall, 136 captures: 15.6 ms of GPU a frame
  with runs, 19.8 without; the captures 5.6 ms. The 15 ms seen for 207 of them
  was mostly other programs' use of the GPU.
- Violet with SWRC_CAPTURE_RUNS=1 (off by default), a walk by the coast: each
  run ended after one capture at SetConservativeRasterEnable, which does
  nothing here; with that let through, 194 passes become 150 and 219 barriers
  131, the pictures are the same, but the gaps only go from 0.9 to 0.7 ms a
  frame. Left off there: a busier place was not tried.
- Played on: Jubilife Village by day, dusk and night, the partner, the first
  battle, the Obsidian Fieldlands, a wild battle, the three catches of the
  trial. Pale hard-edged flecks on dirt and coloured edges on shaded rocks are
  the game's look: its own tutorial card "Take Cues by Focusing" shows both.
- 22 minutes in the Fieldlands (40,000 frames): exit code 0, no stall, Rust
  heap flat at 220-240 MB. SWRC_CMDSTATS=1 itself grows by 28 MB a minute (it
  remembers every dropped list): not for memory measurements. Command lists
  kept: 2,100 to 9,300 in ten minutes, the sweep starts at 60,000. 50 minutes with
  SWRC_LISTS=1 lost none.
- A new game with an empty shader cache: every scene of the opening complete
  from its first picture; the first menu takes over a second to fill.
- On the Steam Deck (handheld, 1280x720, 15 W, without a window): 30 fps
  standing, walking and turning in Jubilife Village and the Fieldlands, and in
  the first battle but for one stretch of 120 frames at 27.3. Loading the
  village drops to 16-30. The GPU needs 6.0-6.3 ms a frame in the village and
  6.7-6.8 in the Fieldlands (SWRC_GPUPROF). 22 minutes in the Fieldlands
  (39,675 frames): exit code 0, no 120 frames under 29.9 fps, no unknown
  handles, memory 2.15 to 2.33 GB (it still rose slowly at the end).
- Compiling it on the Deck (clang 18.1.3): two files crash the compiler at -O1,
  exit code 139.
  swrc_funcs_5.c: "Running pass 'Machine Instruction Scheduler' on function
  '@swrc_f_80b00fc'"; with -enable-misched=false, 'Greedy Register Allocator' on
  the same function.
  swrc_funcs_377.c: 'Greedy Register Allocator' on '@swrc_f_af23af8', with and
  without that flag.
  Both compile at -O0, the last step `swrc build` falls back to; the village
  held 30 fps with file 5 built so. That whole path was not run on the Deck.
  swrc_funcs_3, 4, 5, 6 and 381 were not done after 15 minutes at -O2.
  The module tested has files 5 and 377 from another computer's clang at -O1,
  and 3, 4, 6, 381, 52, 151, 259, 386, 388, 540 and 676 at -O1. The last seven
  need not be: their -O2 output was deleted by mistake while being written.
- Not tried: the Deck with a window, 1440p, version 1.0.0, two hours. No save is possible at
  the village gate: the way there is the third catch and two minutes of talk.

# Pokémon Violet and Scarlet: plants missing in places (fixed)

- On the walk from the coast to the village, the distant reeds, sometimes the
  bushes by the rock and the tall grass at the kerb, were missing in 4 of 20
  runs whose shader cache lacked this place, and stayed missing. The cache
  only mattered for the CPU time it takes: translating shaders up to 3 s late
  never did it, two CPU cores for the whole program (processor affinity 3) did
  it in nearly every start, with a full cache too.
- The game's own race. Plants are drawn in cells, and a cell's signal ("out of
  view": 1, "in view": 0) has two or three handlers: one stores the state in
  the cell's entity (0xa963628), the others (0x8d66780, 0x8c9dfac, 0x8f59b30)
  read it back from there and show or hide the plants. The signal (0x99c5e54)
  calls them in the order they were connected, and worker threads connect
  them while the area loads. A reader connected first always reads the state
  before the change: 69 of 69 such calls set the wrong one, 179 of 179 with
  the writer first the right one. Such a cell is drawn out of view and
  missing close up.
- Cells with the reader first at a start, of those with three handlers: 7 to
  10 of about 100 with twelve cores, 16 to 93 with two; with two handlers: 90
  and 120 of 400.
- Fix (swrc-runtime/src/sv_plants.rs): a reader called by the signal has the
  writers run first. By the code's hash, so only for 4.0.0 of these two games
  (the same code in both), and through the module's function table, so
  nothing is recompiled. Two and twelve cores then draw the same plants.
- A quick test: a start only (frame 560), SWRC_BATCHES=1; the reeds (18 x 538,
  42 x 240) drawn there already means they will be missing at the village.
- Not the indirect draws (Echoes of Wisdom's fault). SWRC_GPU_INDIRECT=1 does
  nothing here: every indirect draw of the world has a base instance, which it
  leaves alone. SWRC_GPU_INDIRECT_ALL=1 takes those too: 8 runs each way, one
  with the plants missing in both. 0.1% of the zero counts were read too early
  (for one frame, while the camera turns); the others are still 0 when the GPU
  is done, so they are parts not in view or at another level of detail.
  Nothing better to see, 180 more draws a frame: off in every game.
- Skipped dispatches and slow file reads were not it either, and keeping guest
  threads to the console's cores (SWRC_CORES=1) does not cure it.
- Short grass that comes and goes is the game's wind, not this.

# Civilization VII on the Steam Deck (17 December)

- Handheld (1280x720), dist build: 60 fps in the menu, 57-59 on the map standing
  or panning, 53-55 zooming; a 20-minute session of turns averaged 55 (lowest
  120 frames 35, none under 30). An autosave was written. Process 2.3 GB, GPU
  memory 2.4 GB, flat after the first minutes.
- Its shaders write 1 MB storage buffers. Where guest memory is copied (AMD on
  Linux) each use was a new copy and the writes were lost: 8 GB of copies in
  the first menu, and the driver hung in its swap-out (only a restart freed
  it). Now the pools it writes are imported (quirks.rs), and one frame's copies
  are held to 1 GB for every title (vk/draw.rs MAX_CHUNKS).
- Open: on the Deck the map's ground has square patches with sand where rivers
  and lakes should be, the same on every start; not on the PC, handheld and
  with the same import setting. Not cured by RADV_DEBUG=nodcc,nohiz,nofastclears
  or SWRC_NO_POOL_EXPORT=1. The ground is made by compute shaders writing
  images (storage images, views of one level): the place to look next.

# Groove Coaster: Wai Wai Party!!!! (0100EB500D92E000)

18 December. Version 1.0.21 (base + update; the 50 DLC packs were not
used). Own engine (Taito), sound through nn::audio + nn::codec Opus,
shaders shipped as .bnsh; subsdk0 is the GLSL compiler. Recompiled as is:
68,203 functions, 99.99% supported, 577 MB of C, game.dll built in 4.5
minutes; no recompile settings needed.

First boot, empty shader cache: warnings, Taito/Zuntata logos, strap
notice, title, then the tutorial on a new save, the main menu and song
choice, all at 60 fps. Two whole songs (Lemon, POP TEAM EPIC, Easy) played
to CLEAR and the result screen at 60.0 fps; the sound dump runs at real
time (20.2 s of audio in 20.2 s, 1,215 frames) with no gaps in the music.
The narrow play field between two wallpaper panels is the game's own
vertical ("tate") layout (2d_boost/game/game_tate16_9.bntx).

One bug: "DLC downloaded. Re-enter SELECT MUSIC?" each time the song list
came up. Same cause as Mario Kart 8 Deluxe: the add-on content list event
clears itself and is polled with TryWaitSystemEvent, and ResetSignal
always succeeding made it look signalled. Fixed by adding the game to
quirks::tells_unsignaled_resets (only this title's behaviour changes).

Untested: harder difficulties (locked on a new save), DLC, online and
local multiplayer, the Steam Deck, a long session.

## Groove Coaster: fully playable check (18 December, branch groove2)

DLC: all 49 packs (0100EB500D92F001-F032; there is no F009), copied from the
library with checksums, given to `swrc extract --dlc` (every block matched
the dumps' hashes) and served from dlc/ beside romfs.bin (2.1 GB). The song
list's DLC tab lights up with one folder per pack, songs carry NEW tags, and
every pack's first song was played on Easy for 40 s by a script (Touhou,
VOCALOID, UNDERTALE, Muse Dash, Arcaea, hololive, CHUNITHM...): no crash,
no missing graphics, 60 fps. 61 more songs (A-E, base and DLC) played for
45 s each in an hour-long run.

Difficulties: Easy, Normal and Hard can be chosen from the start; Hard and
Normal played to the end (failed: a script pressing A cannot follow slides
and holds). Master stays locked until a Hard clear, which needs a person.
Scores, FAILED marks and the chosen avatar survive restarts.

Modes: Play With Others (SWRC_PLAYERS=4) splits the screen four ways, each
player picks their own difficulty with their own controller, Wai Wai Star
effects (MIRROR, CHAIN BOOST) show, and the match result waits for every
player. Local Matching makes a room; Online Multiplayer ranked/private end
in the game's "A communication error has occurred"; News is empty, eShop
closes at once. Collections (all six tabs), Missions, Challenge, Records,
Tutorial, Help and every Config tab open. Config > Judgment has the game's
own audio/video and input offsets and an "Adjust While Playing" stage,
which runs. The game has no touch play: its Controls offer Standard and
Active (motion) controls, in docked and handheld alike.

One crash, fixed: Records asks the network on every visit; offline,
nn::nifm's GetAppletInfo answered success with no values, so the applet ID
was the reply buffer's leftover word (0x49434653) and a library applet was
created that the game never closes. The SDK keeps eight such handles; the
ninth Records visit hit an nn::applet assertion (svcBreak). For this title
GetAppletInfo now fails with "network not available" offline
(quirks::nifm_has_no_applet): Records opened 12 times in a row.

Hour run (62 songs): 60 fps apart from short dips at song loads, memory
flat at 3.7 GB. Sound runs at real time while a song plays (30 s of audio
in 30 s); some 3,200 renderer frames (about 16 s) were dropped as "output
full" over the hour, in bursts around song loads.

## Groove Coaster: in Homeport (19 December, branch groove)

Added to support.rs: the 1.0.21 update (version 1376256, main module build
ID 5B9F3169F8C113B534F67636C01652FB6969D872); the base game on its own was
never played, so Prepare asks for the update. The DLC isn't listed (never
needed; the list would name all 49 packs). Both earlier branches (groove,
groove2) were already merged into botw; nothing was left over.

Prepared fresh with the branch's swrc the way Homeport does it (support
check, extract with SWRC_NO_BROWSE=1, fonts, shaders, recompile, build):
extract 9 s, recompile 14 s, game.dll (126 MB) in 5 minutes, 3.0 GB in
all. With no browsable RomFS copy the shaders step finds no shader files
(0 prepared); the game translates them as it goes, with no hitches seen
on an empty cache.

One bug, fixed per game: the score shown during a song was wrong, only its
last three digits right ("0,000,197" for 232,197; the earlier pictures had
it too). The score is one mesh of nine characters; its vertex shader picks
each character from an array at the end of a uniform block the game binds
0x18 bytes short (0x15c of the 0x174 it fills). The console reads past the
bound size; Vulkan gave zeros past 0x160 (characters 5-9 drew as "0", the
comma as a squeezed "0"). quirks: uniform buffers bound short reach 0x200
bytes for this title (vk::draw::set_uniform_past_size, like Mario Golf's
storage buffers); other games are unchanged (Animal Crossing and Shield
boot as before). Found with SWRC_DRAW_BT, which now also takes plain
DrawArrays (<count>x0).

Songs (headless, PC): U.S.A. (Easy), Lemon (Easy) and POP TEAM EPIC
(Normal), played by a script pressing A, to their results: 60.0 fps the
whole run (lowest 120-frame average 59.8), on an empty shader cache.
Sound: 503 s of audio in a 515 s run (it starts ~12 s in), no dropped
frames, no gaps. Latency added by the runtime: the output queue holds a
steady 7 mixed frames (35 ms) plus the 10 ms device period, about 45 ms,
the same all song long (no drift between the music and the notes). The
game's Config > Judgment has its own audio/video offset for the rest.
Judgments come out as GREAT/COOL/GOOD with FAST/SLOW as the presses fall.

Pictures showing the player card (the profile name) are kept out of the
public contact sheet: the song intro ("PLAYER <name>"), the main menu and
the left panel during songs show it.

# Fire Emblem: Three Houses (010055D009F78000)

18-19 December. Update 1.2.0 (version 327680; main module build ID
89048449BA238C8CF565518B83BF02D3), base and the six DLC extracted (every
block matched the dumps' hashes; the DLC was left out of the runs so far).
Recompiled as is: 93,680 functions, 99.99% supported, game.dll (300 MB) in
16 minutes. First boot: logos, the attract movie and the title at 30 fps.

A new game runs through the update notices, difficulty, the opening movie,
Sothis, the form and birthday choices, the keyboard applet (name entry),
Jeralt and the three lords, the first save, and into the prologue battle.
Four bugs, each fixed per game (quirks.rs):

- Menus over black, with trails of every earlier menu: the 3D picture is
  tone-mapped into the window texture through an sRGB view and the menus
  drawn into it as RGBA8. Format aliases (one image for both) fix it.
- Black scenes with only rim lights: its textures reach the GPU only by
  buffer-to-texture copies (DUMP showed the albedo targets black and the
  textures all zero in guest memory, PEEK agreed). Texture copies to memory
  fix it.
- The PC ran out of memory in the battle (75 MB a second): it adds 16 MB of
  command memory once and records 2.5 MB of lists a frame into it, never
  adding more (the out-of-memory callback never comes). Every list was kept.
  New: nvn::set_command_memory_wraps; used-up command memory wraps to its
  start and the lists recorded over go (the Rust heap stays at ~500 MB).
- The GPU was lost (device lost, fault kind 4 = shader instruction pointer)
  in about five of six runs when a unit fell in battle. Its compute shaders
  and skinning fetch from buffer textures (NVN_TEXTURE_TARGET_BUFFER,
  R32_UINT and RGBA32F) through texture handles; these were made as
  block-linear 2D textures one row high, which scrambles every texel past
  the first 64 bytes. New: vk::set_buffer_textures reads them as one linear
  row (SWRC_BUFFER_TEXTURES / SWRC_NO_BUFFER_TEXTURES). Five runs out of
  five then passed. SWRC_TEXEL_BUFFERS, tried first, had passed once by
  luck.

Byleth's arm looking "not attached" in the attack scene: the same before
and after the buffer-texture fix. The coat is worn over the shoulders; its
empty sleeve swings with the motion and its open end shows black (the
inside of the outline hull), so the gauntleted arm seems to come out of
nowhere. Not confirmed against the console.

Sound: the dump of the opening (468 s) is continuous with sensible levels
and no clipping. Memory: ~10.3 GB private, 6.4 GB working set. Mostly 30
fps; 20-24 at times while the PC was busy with other work.

Untested: winning the prologue (a script ended eight turns without
reaching the enemy), the monastery, later chapters, the DLC, the Steam
Deck, a long session. Animal Crossing and Shield boot-tested with the
fe3h build.

# Super Mario 3D World on the Steam Deck: the map's frame rate (19 December)

The user saw 45-47 fps on the World 1 map in handheld mode on the Deck. The
Deck's own log of that session: 60 fps in most stretches, 42-50 in about one
in thirty (the map among them), with the GPU thread's submissions up from
3 to 8-12 ms in those stretches. The PC (5600X, memory copied as on the
Deck with SWRC_NO_HOST_IMPORT=1) runs the map at 135 fps unpaced; four cores
change nothing, so it is the speed of single threads. The game's main
thread is the busiest: 65% recompiled game code, 17% runtime, 18% waiting.

- About 2,700 NVN calls a frame took the kernel lock: blend, channel mask
  and depth-stencil state setters (~1,100), the sampler builder (60
  samplers a frame, 14 calls each), sampler compares, memory pool getters.
  Each locked call also checked for a guest handler under the lock first
  and copied the function's name (an allocation). These only write the
  title's own structs: they run without the lock now, in every title (state
  procs through one implementation for both paths, nvn/state.rs `Acc`;
  objects.rs fast_handler). Host functions without a guest handler skip
  that check (hle::maybe_guest), and names are shared, not copied. About
  300 locked calls a frame are left. SWRC_NO_FAST_HLE=1 turns all fast
  calls off.
- PC, map, paced at 60, CPU time per frame of the main thread (the PC was
  shared with other jobs, so ranges): 5.8-6.8 ms before, 4.65-5.4 after;
  the three busiest threads together 15.6-15.8 ms before, 12.0-13.2 after.
- Not measured on the Deck yet (it was away); its build is ready to try.
- SWRC_SAMPLER_GUEST=1: the sampling profiler on the main thread.

Animal Crossing (NOO-6) and Shield boot-tested with pictures, both with an
empty shader cache, and 3D World with an empty cache to World 1-1.

# Kirby's online question, Metroid Dread on a Steam Deck (19 December)

- Kirby, "Use" at "Would you like to connect online?": still not a hang
  and not nifm. The game opens its agreement page (nn::web::
  ShowOfflineHtmlPage, agreement.htdocs) and goes on only when the page
  leaves for http://localhost/?ret=Yes; a failed call, another exit reason,
  ret=No and ret=Cancel all ask the question again (the code after the call
  at 0x869f884 writes "Cancel" for each of them; ret=No tried: asked
  again). There is no network answer to give earlier. The page closed at
  once and the question came straight back, so "Use" seemed to do nothing:
  the five-second line at the bottom was easy to miss. Now a box over the
  game says that the online features aren't available and to choose Do Not
  Use; the page stays "open" (the game waits, as on the console) until the
  player presses A or B (menu_ui::message; headless runs close the page at
  once as before). Do Not Use then goes on as before. SWRC_MESSAGE_SECS=<n>
  closes the box by itself (tests).
- Dread, the wait before Who's playing? on a Steam Deck: on the PC the
  window opens 0.8 s after start (game code loaded), so the runtime is not
  it. Started from Steam, swrc-gui --launch first synced every game with
  every linked machine: with the PC away or asleep that was 3 s trying to
  connect plus 1.5 s looking on the network, every time (4.7 s measured
  with a linked machine that isn't there). Now only the game being started
  is synced, with 1.5 s to connect and 0.5 s to look (2.2 s); the rest sync
  after the game as before. The log says how long it took ([start] lines:
  saves, game code loaded, window opens).
- Dread's opening, jerky on a Steam Deck: the real game's real-time
  cutscenes run at 30 fps and play at 60 (Digital Foundry), and the
  opening's movie pictures (VP9, 30 fps) are even on the PC: SWRC_FRAME_HASH
  shows each picture for two frames. The window was the cause. Linux has no
  refresh clock (vsync.rs is Windows only), so the window slept 16 ms, then
  drew: more than a 60 fps frame, and the newest frame won. On the PC with
  SWRC_NO_VSYNC=1 (the same path) frames reached the screen a median 34 ms
  apart (about half of them dropped); now the window wakes when a frame
  comes and shows each: median 16.7 ms. With a refresh clock (Windows)
  nothing changes.
- Tried and left out: picking movie pictures half a frame ahead. Dread's
  movie thread copies a picture about every 8 ms, not once a frame, and
  the cadence on the PC was even with and without it.

# Paper Mario: The Origami King (0100A3900C3E2000)

18-19 December. Base game 1.0.0 only, no update (main module build ID
BDD6DC7DA7A69290B443DB41243319D6547C3D24). Recompiled as is: 75,653
functions, 99.99% supported. Three fixes, each for this game only:

- It stopped at startup on an SDK assertion: nninitStartup starts a
  StandardAllocator with no address and 0xF_8000_0000 bytes, more than the
  default 8 GB alias region. quirks::vamm_alias_size gives it 64 GB.
- Every scene but the title's sky was black: its deferred lighting is a
  compute pass that stores the lit scene into an image. Storage images
  (vk::set_storage_images, on demand) fix it.
- The 1,000-Fold Arms are aimed by tilting the controller. New:
  input::stick_gyro; with it on, the right stick turns player 0's
  controller (the six-axis lifos of every style get an integrated
  orientation; SWRC_STICK_GYRO_SPEED sets turns per second at full tilt,
  default 0.35). It integrates real time, not frames. R in the game puts
  the arms back. No other game turns it on.

Played from a new game: the drive through the forest, Toad Town, the
castle, Origami Peach, the dungeon, freeing Olivia (arms aimed with the
right stick, then pulled with ZL+ZR and the stick), the hammer, Bowser
pulled out of the wall, the second magic circle, the secret stairs, the
first save block (saving works), the spiral stairwell, King Olly on the
ramparts and the first ring battle. The ring system works and looks
right: rings are picked and turned with the left stick, the "Great
Lineup!" bonus comes up, the boots jump down a line and the hammer hits
a 2x2 block. The castle is lifted, the game saves, and Mario lands in
Whispering Woods (stuck in a tree: mash A to free him; not a bug).

Frame rate: 30 fps paced, as on the console; 93-97 fps unpaced in play
(about 140 in quiet scenes). The grey noisy strip at the top seen in
earlier uncapped pictures did not come back with this build, paced or
unpaced (every capture checked had no grey rows). Draws without a vertex
program are skipped for a few frames while a scene loads; nothing visible.

Animal Crossing (daytime) and Shield boot-tested with this build: both
reach play at 30 fps.

Untested: past the start of Whispering Woods, the Steam Deck, a long
session, a careful listen to the sound (a dump was recorded; the title
music plays at sensible levels).

# Preparing Smash faster: no more 192 MB header in every file (19 December)

A player reported about three hours to prepare Smash; the PC's last full
build took 3 h 35 min with 12 compilers. Every one of its 1,799 generated
C files included swrc_funcs.h, which declares every recompiled function:
192 MB, 4.17 million lines.

- Measured with Homeport's own compiler (clang-cl 22.1.8, found through
  the LLVM registry key): a file that only includes swrc_funcs.h takes
  21 s and 3.0 GB at /O2 (24 s at /O1). A 1 MB generated file: 26.4 s and
  3.1 GB before, 4.9 s and 142 MB now; 4 MB: 31.9 s to 11.2 s; 8 MB at
  /O2: 53.5 s to 34.2 s (3.3 GB to 417 MB). -ftime-trace on the 8 MB file:
  front end 23.9 of 49 s, 20.9 s of it reading declarations.
- Now each file includes swrc_runtime.h and declares only the swrc_f_
  names in its own text (emit::with_declarations). The object code is the
  same (disassembly compared on three Smash files; game.map lists the
  same 168,093 + 4,004,755 functions). swrc_funcs.h is still written, for
  tools and the e2e test; SWRC_IMAGE_BASE/SIZE/ENTRY moved to
  swrc_image.h, which the glue includes (rebuilt when it changes).
- 60 files picked evenly by size (3% of the C), two compilers: 1,388 s
  before, 593 s after; compiler time 2,769 s to 1,177 s.
- Full Smash build, six compilers (C converted from the installed copy):
  2 h 04 min (main 87 min, late 37 min). Before, with six it would be
  about 4 h 50 by the sample's ratio. Memory stayed low enough to keep
  14 GB free; before, each compiler needed 3 GB just for the header.
- The late function table (4 million entries) still takes 130 s and
  7.6 GB in one file: it needs every declaration either way, and runs
  beside the big files. Not split.
- Slow tail: 11 files still hit the 5-minute limit and finish at /O1, and
  swrc_funcs_380.c (functions of 50,000 instructions) at /Od after 20
  minutes, as in the installed build. All were done in the first 45
  minutes (largest first), so the wasted ~70 compiler-minutes cost about
  12 minutes at six compilers. Building those at /O1 from the start would
  save that; left as it is.
- Smash with the new build: a match on Kongo Falls (Mario against a CPU)
  played to the results at 60 fps (dips to 48-52 only while menus load).
  Link's Awakening 1.0.0 recompiled and built from scratch with the new
  code (280 files, 13.7 min with six compilers; its header was 9 MB) and
  runs its opening on the beach at 59-60 fps with an empty shader cache.
## Paper Mario: The Origami King 1.0.1 (19 December)

The 1.0.1 update (version number 65536, a 30 MB NSP) only replaces the main
program and patches a little of the RomFS: the main module has a new build
ID, E74395F066FD8CCB51EC17B39B3DA2C8CF520089 (same size as 1.0.0's); sdk,
subsdk0 and rtld are byte for byte the same. Prepared the way Homeport does
with an update (extract --update: the update's code in place of the base
game's, its RomFS patch applied and every block checked) and recompiled:
75,652 functions, 99.99% supported, built in about 12 minutes.

Nothing had to change in the runtime. The game's quirks (64 GB alias
region, storage images, right stick as gyro) are keyed by title ID and none
of them patches or hooks a code address, so they apply to 1.0.1 as is (the
quirks line is in the log).

Played with 1.0.1: the title screen; the Whispering Woods save made on
1.0.0 loads (Mario freed from the tree, walked the first clearings); the
first save block's save loads, then the secret stairs, the spiral
stairwell, the ramparts with Peach and King Olly, and the first ring
battle: rings picked and turned, the "Great Lineup!" bonus, the boots
taking out all four Goombas in one jump, then the second wave (Shy Guys).
Lighting, colours and text look the same as on 1.0.0. 30.0 fps in play
(paced, as on the console); one dip to about 16 fps for the few seconds
the ramparts first load (its textures loading). No errors in the logs.

support.rs now prepares both 1.0.0 and 1.0.1 (each with its own build ID);
1.0.1 is the recommended setup. Untested with 1.0.1: the 1,000-Fold Arms
(the right-stick gyro is not tied to the game's code) and the Steam Deck.

## Prepare never takes all the memory (19 December, branch memcap)

A player's 32 GB PC froze near the end of a Smash build (old build): nine
clang processes on the largest files took all 32 GB and it had to be
restarted. Even after fastbuild a few files are big: Smash's late function
table needs 7.6 GB, its 60 MB function files about 3 GB at /O2.

- compile.rs: before each compiler starts, the free physical memory is
  read (GlobalMemoryStatusEx; MemAvailable on Linux). It starts only when
  what is free covers a margin (10% of memory, at least 2 GB), what the
  running compilers are still expected to take (their estimates less the
  memory already gone since the first of them started), and this file's
  estimate: 100 MB + 50 bytes per byte of C (fastbuild's measurements: 1 MB
  of C 142 MB, 8 MB 417 MB, the 152 MB table 7.6 GB), at most half of the
  machine's memory. One compiler always runs; waiting ones start in queue
  order, so the largest still go first and a big file isn't passed by
  small ones forever. Retries (/O1, /Od, the crash retries) pass the check
  again. The log shows `waiting for memory: X GB free, N compilers running,
  FILE needs about Y GB (keeping Z GB free)`, at most every 30 s.
- Default compilers: one per thread, at most one per 2 GB of memory.
- The helper that compiles for a linked machine (remote.rs) passes the
  same check. SWRC_BUILD_MEM_MARGIN_MB changes the margin,
  SWRC_BUILD_MEM_BUDGET_MB caps the estimates of the running compilers
  (testing, or a machine to keep free), SWRC_BUILD_MEM_CHECK=0 turns the
  check off.
- Link's Awakening 1.0.0 recompiled and built from scratch with it while
  two other builds ran (9 GB free at the start, 12 threads): 18 min, free
  memory never under 4.6 GB, 7-12 compilers depending on what was free.
  The new module runs 3,300 frames headless, the same draws per frame as
  the installed module. With SWRC_BUILD_MEM_BUDGET_MB=1200 the 24 largest
  files rebuilt one or two at a time (never more), 528 s.
# Kirby and the Forgotten Land 1.1.0 (19 December)

The 1.1.0 update (version number 65536, a 51 MB NSP) replaces only the main
program: the main module has a new build ID,
A6CE40DC3AEDB1BECACD2F1FF4515307C7F2E630 (1.0.0: D9BA7DB7...). sdk,
subsdk0 and rtld are byte for byte the same. Prepared the way Homeport does
with an update (extract --update: every block of the patched RomFS checked)
and recompiled: 83,887 functions (1.0.0: 83,835), 6.82 million
instructions, 99.98% supported, 135 C files.

What 1.1.0 adds to the RomFS: 13 new message files (UpgradeDlc.msbt, one
per language) and changes to 22 files (the title menu's layout, the
scripts in basil/App, Scn and Seq, the word filters, three heap-size
tables). The new text is a shop prompt: "Would you like to visit Nintendo
eShop and upgrade ... to the Nintendo Switch 2 Edition + Star-Crossed
World?" (button TopBtnUpgrade). Star-Crossed World itself is not in the
update: it comes with the Switch 2 Edition, a separate purchase. No
upgrade button showed on the title screen or in the pause menu here, so
it couldn't be pressed; were it to open the shop (applet 0x14), that page
would close at once like the other web pages (not seen). Nothing needed.

Nothing had to change in the runtime. The Kirby quirks (one npad style,
storage images, self-reads, missing vertex inputs reading 0, 0, 0, 1, the
online-agreement box) are keyed by title ID, and none patches or hooks a
code address, so they apply to 1.1.0 as is (the quirks lines are in the
log). The online-agreement box matches the page's path
(agreement.htdocs/), not an address.

Played with 1.1.0 on the PC: an empty shader cache and a new game: "Would
you like to connect online?", "Use" shows our box (windowed run; headless
runs close the page at once), Do Not Use, the difficulty, the opening movie
and the beach at Point of Arrival. A copy of a 1.0.0 save loads (file
select, Continue) into Waddle Dee Town and saves there; the world map with
green trees (the Dec 15 fix holds); Downtown Grassland, played a while
(enemies, inhaling, the first cages). 30.0 fps throughout. The first build
dipped to 26-29 fps in places: it was made while the PC was busy, and two
large C files ran past the compile time limit, so one (swrc_funcs_42.c) was
built without optimisation. Rebuilt with the PC quieter (both at /O2), the
same places ran at 30.0. Not tested with 1.1.0: the Steam Deck, later
stages.

support.rs now prepares both 1.0.0 and 1.1.0 (each with its own build ID);
1.1.0 is the recommended setup.

## The Legend of Zelda: Skyward Sword HD (19 December, branch sshd)

Prior work: Sky Recomp, a static AArch64-to-C port of this game for PC
(license "Other": read for hints only, no code taken). Its notes point at
the same areas that needed work here (controller styles, audio renderer
details); zeldaret/ss is the Wii version and doesn't apply.

Prepared base 1.0.0 with the 1.0.1 update (extract --update); main
module build ID 5441AF3C89F97E1D25A8CCF14C742BF82336D8A8. 115,795
functions, 99.99% supported; game.dll built in about 10 minutes (6 jobs).

Fixes, in the order the game hit them:

- svcBreak right after the controller screen: the game passes
  GetNpadStyleSet's result to GetVibrationDeviceHandles, which asserts one
  style, and player 1 reported Pro Controller and dual Joy-Con. Per-game
  quirk: one npad style per controller (input::single_style, as other
  games use).
- The controller screen came back every 22 frames: each frame the game
  reads the console's own controls (Handheld, unplugged) and takes any
  pressed button as the player switching to them. Their sample ring was
  empty, GetNpadState then left the caller's stack as it was, and the
  leftovers read as buttons. Per-game quirk: idle handheld samples (zero
  samples in the unplugged handheld ring; input::idle_handheld_samples).
- Host crash on the movie thread (the allocator's thread value overwritten
  with 0x10101010...): the movie player's video output is format 3 into a
  1920x1080x4 buffer, which got the NV12 frame copied over the thread
  object behind it. Format 3 now takes the texture path (movie.rs; shared,
  only format 3 changes).
- Froze a few frames into the opening after the name entry: the sound
  thread spun inside its stream catch-up loop holding a lock the game
  thread wanted. The game marks every wave buffer end-of-stream and reads
  GetVoicePlayedSampleCount as the position in the current buffer; on the
  console the count starts again at a stream's end, ours kept growing.
  The renderer now resets the played count at an end-of-stream buffer and
  honours DecodingBehaviourFlags (skip pitch and rate conversion; reset at
  the loop point). Shared audio code: boot-tested Animal Crossing and
  Shield.

Played on the PC (headless, a Pro Controller layout): the opening movie
with subtitles, A skips it; the title; Quest Logs; Options (Button-Only
Controls is forced with a Pro Controller; "Use Motion Controls for Aiming"
set Off, the camera one is Off by default); a new game with the keyboard
applet; the dream (the voice calling the name); the flyover of
Skyloft; Link's room with the loftwing at the window and Zelda's letter;
walking around the Knight Academy and through a door. 60.0 fps throughout
(1.4 ms of submits a frame). Sound plays all the way (checked in the
sound dump: no voice ran dry). Faces, eyes and lighting look right in the
pictures.

Untested: Skyloft outdoors, the loftwing and the Wing Ceremony, sword play
and item aiming with buttons only, saving at a statue, the Steam Deck.

## Shared warm-up lists (20 December, branch warmshare)

Homeport already keeps, per game, the pipeline keys it built
(shader_cache/pipelines.list) and builds them again in the background at
the next start. Now players can opt in to pool those lists per game build,
so a first visit to an area is warmed with what other players' games
built there.

- What a key holds: the translated shaders' names (`vs_` + 24 hex digits:
  a hash of the shader's code and translation settings, perhaps `_v` + 8
  for a variant) and the render state as small numbers (attribute layout,
  colour and depth formats, blending, a few switches). Checked against the
  real lists of every game in the library: no paths, device names, times
  or anything else. The shared form is checked field by field and written
  again in one canonical form, so nothing else can ride along. Format,
  limits and validation: swrc_profiles::warmshare (format version 1; per
  title id + build id, the build id being the main NSO's, as the support
  table spells it).
- Setting: off by default, in Troubleshooting tools ("Share pipeline lists
  with other players", one line saying what is sent), with the server
  address; no server is built in. Kept in warmshare.json beside Homeport's
  settings with a random secret; the uploader id sent with a game's keys
  is a hash of the secret and the game build (players can be told apart,
  not identified, and two games' ids don't match up).
  `swrc-gui --warmshare on URL|off|status|upload FOLDER` does the same
  from a command line.
- Game start: Homeport passes SWRC_WARMSHARE_URL and SWRC_WARMSHARE_GAME
  (title/build). The runtime's warm-up thread fetches the merged list
  first (system curl, gzip, at most 10 s, on that thread: the game never
  waits), drops keys whose formats or limits this GPU lacks (a key from an
  NVIDIA machine can name D24S8, which AMD doesn't do), adds the rest to
  pipelines.list and notes them in pipelines.shared so they aren't sent
  back. Offline or no server: a line in the log, nothing else. Keys whose
  shaders aren't in the shader cache are skipped by the warm-up as always
  (Prepare translates every shader, so normally they are there).
- Game exit: Homeport sends the keys in pipelines.list that aren't in
  pipelines.shared (sent or received before), at most 50 000 a time.
- Server: `swrc-warmshare` (crates/swrc-server/src/warmshare.rs), its own
  program beside the online play server (that one runs in a player's home
  with its own certificate; this is one service for everyone). Plain HTTP,
  by default on 127.0.0.1:8787, meant to sit behind a web server with
  HTTPS (`--behind-proxy` takes the address from X-Forwarded-For, only
  from a proxy on the same machine). `POST /warm/v1/{title}/{build}`
  takes an upload (16 MB at most, refused whole if any field or key is
  off, title must be in the support table and the build one of its known
  builds); `GET` hands out the merged list, gzip when asked. A key is
  served once `--min-uploaders` (default 2) distinct uploaders sent it;
  until then it waits with those uploaders' ids (64 bits of them), which
  are dropped when it is confirmed. Caps per game build: 100 000 waiting
  keys (the oldest go) and 100 000 confirmed. Rate limit per address (IPv6
  per /64): 6 uploads and 60 downloads per 10 minutes, in memory only,
  forgotten after the window; the log never names an address. Data: one
  JSON file per game build in `--data`, written every 10 s when changed.
  The threshold keeps one broken client's junk out; it doesn't stop
  someone with several addresses and made-up ids (the GPU check on the
  client side is what keeps a crafted key from reaching the driver).

Tests: format, canonical form, validation, uploads and shared lists
(swrc-profiles); pool, threshold, caps, restart, rate limiter, request
checks, proxy address (swrc-server); the GPU check (swrc-runtime);
uploader ids and no request when nothing is new (swrc-gui). End to end
on the PC against a local swrc-warmshare (127.0.0.1 only), Shield
headless for 2700 frames, each player a test folder with a copy of the
game's translated shaders and no pipelines.list, its own settings folder:
- Player A: shared list empty; built 195 pipelines; sent 195 (counted,
  none served yet: one uploader). Sending again sent nothing.
- Player B: the same 195; with the second uploader all 195 confirmed.
  Served list 55 KB, 6 KB gzip.
- Player C: "[warmshare] shared list: 195 keys, 195 new here",
  "[pipelines] 195 of 195 warmed in 0.3 s"; in its slow frames 0
  pipelines built mid-game (A: 167, 413 ms of them). Its send afterwards
  sent nothing (they came from the server).
- Server down: "shared list not fetched (server not reached)", the game
  played on. Junk upload 400, unsupported game 404, the seventh upload in
  the window 429; the server's log and data name no address.
- Sharing off: Animal Crossing and Shield boot tests (2700 frames, empty
  shader caches) as before: title, Tom Nook's talk, the island at 8 PM;
  Shield's title, Crown Pass, the forest; 30 fps after the start.

Untested: the settings window itself (built, not looked at), the
`--launch` (Steam) path's send after exit, the Steam Deck, HTTPS behind a
real proxy, a server under load. What hosting needs: a machine with the
`swrc-warmshare` binary, a web server with a certificate in front of it
(Caddy or nginx: proxy to 127.0.0.1:8787, pass X-Forwarded-For, start with
`--behind-proxy`), a data folder, and the address put in the players'
setting (no address is built in).

# Pipeline libraries: no more first-visit pop-in (20 December, branch gpl)

A pipeline seen for the first time was built on a worker and its draws
skipped until it was ready: pop-in the first time an area is seen (a player
saw it in Pokémon Sword entering a building, on a Radeon 780M). Titles whose
draws wait (Breath of the Wild, Odyssey, 3D World, Golf, Tennis) built it on
the GPU thread instead: a hitch.

Now, where the GPU has VK_EXT_graphics_pipeline_library with fast linking
(and independent interpolation decorations), it goes the way DXVK does
(vk/pipeline/library.rs):

- At start every vertex and fragment shader in the shader cache is compiled
  by itself as a library (pre-rasterization or fragment shader part), newest
  first, on two to four threads below the game in priority. Vertex shaders
  get the state most draws have (filled polygons, no depth clamp, the
  title's depth mode); other states, tessellation and geometry stages are
  compiled when first needed, ahead of the optimised pipelines in the
  workers' queue.
- A new pipeline key is linked from its two shader libraries and the vertex
  input and fragment output libraries (small; made on the spot) without
  link-time optimisation, and drawn with on that frame. The optimised
  pipeline is built in the background as before (same pipeline cache, same
  warm-up list) and takes the linked one's place; the linked one is
  destroyed 32 completed submissions later.
- A draw that must wait compiles the libraries it lacks on the GPU thread
  instead of the whole pipeline (or waits for the worker that has them):
  the next pipeline with either stage then needs no compile there at all.
- Stages compiled alone cannot know their partners, so linked pipelines use
  two independent sets (INDEPENDENT_SETS): set 0 the pre-rasterization
  stages' bindings, set 1 the fragment stage's (its module decorated for set
  1). Their descriptors are allocated and written, not pushed (a layout
  takes one pushed set); the optimised pipelines keep the one pushed set,
  and their speed is unchanged. Draw state memoized per signature
  (nvn/draw.rs `prepared`) is not kept for a linked pipeline, so the swap is
  seen at the next draw.
- SWRC_NO_GPL=1: off (today's behaviour). Off too without the extension or
  without fast linking. SWRC_GPL_ONLY=1 (debugging): keeps the linked
  pipelines and builds no optimised ones. SWRC_SLOWFRAMES prints `[gpl]`
  lines: pipelines linked, time on the GPU thread, libraries compiled.

Measured on the PC (RTX 5070, driver 621.14), headless, the shader cache's
translations kept but no pipeline cache, no warm-up list, and a fresh driver
cache per run (`__GL_SHADER_DISK_CACHE_PATH`); skipped draws counted with
SWRC_SKIPLOG:

| | before | after |
|---|---|---|
| Shield, 2,700 frames: draws skipped | 1,662 (pop-in for 27 frames on reaching the forest) | 17 (single frames) |
| Animal Crossing, 2,700 frames: draws skipped | 24,058 (pop-ins of up to 25 frames, six times) | 195-966 (single frames but one of 17) |
| Breath of the Wild, 1,800 frames (draws wait): frames over 45 ms | 145, 26.4 s in all, 5 over 1 s | 51-57, 8.2-9.2 s in all, 1-2 over 1 s |

With an empty shader cache (everything translated as it is met, the usual
boot test), Shield skipped 3,119 and 3,174 draws before, 2,754 and 2,157
after; Animal Crossing 18,643 before, 7,212 and 8,241 after. Library jobs a
draw waits for go first in the workers' queue, in order (taken newest first
they held some pipelines back for 25 frames: 4,683 skips in one run).

- The draws still skipped are those of the first seconds, before the
  libraries are all compiled, and pipelines with a depth clamp (one frame:
  their vertex library is compiled when first needed).
- Linking costs 0.3-1 ms a pipeline on the GPU thread (with the interface
  libraries it makes). Compiling the libraries ahead took 3-5 s (Shield,
  437 shaders), 9-19 s (Animal Crossing, 890) and 16-39 s (Breath of the
  Wild, 4,373), less once they are in the pipeline cache.
- Breath of the Wild with its full warm-up list and pipeline cache: the
  first picture came as before (7.7, 7.7 and 7.1 s before; 7.3 and 7.1 s
  after, pictures every 15 frames); time in slow frames up to the outdoor
  save's first frames 6.1, 6.1 and 6.0 s before, 6.4 and 6.3 s after. 1,100
  of the pipelines it needed by then were not warmed yet and were linked.
  Its pipeline cache file grows from 19 to 51 MB with the libraries.
- With SWRC_GPL_ONLY=1 Shield drew the same pictures through 2,700 frames
  (every draw with a linked pipeline). SWRC_NO_GPL=1 skips as before.
- Boot tests (empty shader cache) of Animal Crossing and Shield: the same
  pictures as before at every 300th frame, 30 fps.

Not tried: AMD (RADV on the Steam Deck, AMD's Windows driver), Intel. The
GPL path is taken only where the driver says linking is fast and
interpolation decorations may differ; RADV should report both (not
checked here), so the Deck would take it. Memory: the libraries add to
the driver's memory (not measured). Odyssey, 3D World, Golf and Tennis wait for their
draws as Breath of the Wild does and should hitch less; not run.

## Mario Kart 8 Deluxe 4.0.1 with the Booster Course Pass (20 December, branch mk8u)

The dumps: base, the 4.0.1 update (v1507328, "v23") and a 124 KB file
named a "Wave 1-6 DLC Unlocker". Inside it: one add-on, 0100152000023001
v1114112, with a ticket and a RomFS of two files, contents.dat (4 KB of
signed-looking data the game checks) and version.txt ("10002"). That is
how the real Booster Course Pass is shipped: the courses and characters
are in the update, the add-on only unlocks them; every block matched the
dump's own hashes. Used as DLC (extract --dlc). The Dec 18 bring-up had
already used 4.0.1 (main build ID 158C0C7399AABD7BF83795C2EF3484C7);
recompiled as is with its settings: 100,883 functions, 99.99% supported,
no missed switches.

Fixes, in the order met:

- The test rig first had no system data (fonts copied without
  sysdata/): svcBreak at the first Mii use (0100000000000802). Prepare
  makes it; not a code change.
- "Ver. 1.0.0" on the title: the update's control NCA carries the base
  title id and no patched sections, so `load` dropped it with the base
  game's NCAs and the base control.nacp was used. Update control NCAs are
  kept now (swrc-cli; shared, Prepare only: a game shows the update's
  name, icon and display version once prepared again).
- Silent sound mix: the renderer is REV4 and its Aux effects use the older
  parameter layout (capacity at +0x58, no frame count): read as the newer
  one they had capacity 0, every frame returned silence and the six
  buffers of mix 1 they replace stayed silent. Quirk (old Aux layout,
  audren_engine.rs): capacity from +0x58, frame = the renderer's sample
  count. The return data comes back now (misses only around loads).
  Breath of the Wild has such effects too (total 0 in its logs); left as
  it was until it is checked.
- hid command 202 (GetActualVibrationValue) asked every frame, logged as
  unknown 40,000 times a race: answered (no amplitude, 160/320 Hz;
  shared, it only gave an empty reply before).
- The menus' preview clips (UI/cmn/movie/MovieMenu.mp4, H.264 512x608)
  were black: the SDK 4 movie::Decoder constructor (no priority) is not in
  the built-in hle_try list; added to games/0100152000022000.recomp.toml
  as Mario Tennis Aces does. Then the main menu stopped taking A: the
  game keeps its own clock and takes only the picture whose time is
  exactly its next one (0x8381ab8 compares), releasing the others
  uncopied. Paced by the wall clock no time ever matched, and pictures
  carried their input's time (decode order, B-frames). Quirk (movie.rs
  title_paced): pictures handed out in order with their own times, each
  taking the earliest input time not yet given out. Clips play.

Played on the PC (headless, a Pro Controller layout, A held with a
6-frame gap for menus): title (L+R as two quick taps; held from the first
frame it was not taken), the Mii choice ("Player"), the main menu,
Single Player; Grand Prix 150cc Mushroom Cup: Mario Kart Stadium to the
results and on into Water Park; VS race on the Booster Course Pass's Spiny
Cup, Wii Rainbow Road, to the results (its characters and the 12 cups of
waves 1-6 show); Grand Prix Flower Cup: Mario Circuit, Toad Harbor and
Twisted Mansion whole, Shy Guy Falls started (the script drove into a
wall there). 60 fps in races and menus (Flower Cup: 280 windows of 120
frames after the PC went quiet, two under 58, both race loads; 34-47 fps
only while a cargo build ran beside it). Sound in the dump all the way, no
voice ran dry; silences only at loads.

Boot tests (empty shader cache) of Animal Crossing and Shield with this
branch: the same scenes as the last ones at 30 fps (Animal Crossing at
night now, its clock).

Untested: Battle, Time Trials, 200cc/Mirror, local multiplayer, online,
amiibo, the Steam Deck, a two-hour run.

## Skyward Sword HD: the brown haze (20 December, branch sshd-haze)

The flyover of Skyloft after the legend was under a brown wash, with the
near tower, cliff and loftwings flat dark-brown shapes; the console shows
a blue sky (checked against a recording of the same shot). Quest Logs'
background was brown too.

Cause: a colour clear with a channel mask. Before its fog pass the game
clears only the alpha of the finished picture (ClearColor, mask 0x8),
then ORs each pixel's fog amount into the alpha (logic op OR, colour
0x8700) for the composite after it. Vulkan's clears always clear every
channel, and the runtime cleared all four (it said so in the log), so the
picture went black under the fog: the composite then mixed the blurred
copy over black by depth, which is the brown haze, and near objects (the
least fog) showed the black most.

Found by dumping every target after chosen draws (SWRC_DUMP_AFTER, in a
DRAWLOG frame): the picture was right after the far scene, the near
objects and the copy into the post chain, and black right after the fog
draw, also with its logic op replaced by a MAX blend, so not the logic op.

Fix (shared): a colour clear of some channels is drawn, a triangle over
the scissor writing the value through a colour write mask of those
channels (vk/masked_clear.rs, one small pipeline per pass layout; works
with the second GPU thread). All-channel clears are as before; a layered
pass still clears every channel. SWRC_NO_MASKED_CLEAR=1 goes back to
clearing all channels (comparing). Of the games' logs on hand only Luigi's
Mansion 3 also clears with a mask.

Now the flyover, the statue, the plaza, the dream, Link's room, the
Knight Academy and Quest Logs' background look like the console. Animal
Crossing and Shield boot as before (same pictures; neither clears with a
mask), and Breath of the Wild plays as before (no masked clears either).

The freeze in the opening (seen three times, each near frame 4095, once
for minutes, then it went on): the sound thread is running a loop that
byte-swaps big-endian 16-bit samples, called from its stream code, while
three threads wait in LockMutex for it. Like the stream catch-up found
on 19 December, but not fixed here.

## Kingdom Hearts HD 1.5+2.5 ReMIX: bring-up (20 December, branch khhd)

The Nintendo Switch 2 edition (010090C022978000, no update; the Switch's
own is a cloud version). A title of six programs, ...000 to ...005: 0 the
launcher (MareLauncher, with the 358/2 Days and Re:coded theaters), 1
Kingdom Hearts Final Mix, 2 Re:Chain of Memories, 3 Kingdom Hearts II Final
Mix, 4 Birth by Sleep Final Mix, 5 the KH1 theater. The launcher starts a
game with nn::oe::ExecuteProgram. SDK 20.5, key generation 21.

It renders with **Vulkan**, not NVN: subsdk0 is the console's Vulkan driver
(NvRm channels, its own shader compiler; 265 vk* exports); main imports 94
Vulkan 1.0 functions and vkCreateViSurfaceNN. subsdk1 (movies) uses NVN.
vkhle.rs replaces the driver's exports by name (`hle` in
games/010090c022978000.recomp.toml) and passes the calls to the host's
Vulkan: AArch64 and x64 struct layouts match, so structs are copied with
their pointers translated (pNext chains: known plain structs kept, others
dropped and logged). Host-visible memory is a guest arena at 0x10_0000_0000
imported with VK_EXT_external_memory_host, so the game's mapped pointers are
guest addresses; the swapchain is emulated (1920x1080) and each present is
read back and shown through nvn::show_foreign_frame.

What it took:
- Extract: `--program <n>` (SWRC_PROGRAM) picks the program; the RomFS's
  last IVFC hash level is bigger than its data needs (only the needed bytes
  are checked now). The RomFS is compressed (expanded on extract).
- fs: OpenDataStorageWithProgramIndex (205; Kingdom Hearts reads
  SettingMenu.pkg from the launcher's RomFS), GetFileSystemAttribute (16);
  every program uses the title's save folder.
- Vulkan pass-through: u32 counts on the stack have garbage upper halves
  (a 1.2 TB allocation in vkCmdPipelineBarrier); the game sees the mappable
  memory types first (KH1 takes the first type a buffer allows when it asks
  for no property and maps it).
- am: ExecuteProgram, the user channel (121/122, PopLaunchParameter kind 1),
  GetPreviousProgramIndex. `swrc run` starts the next program from
  programs/<n>/ beside program 0's folder with the same arguments when the
  program asks; Homeport's Prepare converts every program of a title in
  games::PROGRAMS.
- quirks (this title only): idle Handheld samples and one npad style (the
  launcher's cursors ignored the d-pad and stick: it read its own stack as
  the Handheld npad), no nifm applet (offline its network prompts made
  applets with junk ids), a 1 ms Windows timer (KH1 paces frames with the
  SDK's periodic timer: 16.7 ms deadlines became 31 ms, 30 fps).

Now: the launcher (offline it asks whether to play without converting
Cloud Version save data: Yes), the collection menu, KH1 started from it:
title, a new game's settings, the opening movie (sound), the Dive to the
Heart and walking on the Station of Awakening at 60 fps (cutscenes 30, as
made).

Open (since fixed or not seen again, see below): on KH1's title A (and
PLUS) were ignored until another button (B) had been pressed; some A
presses in menus were dropped. The child program's log replaced run.log. Programs 2-5 are not extracted on
the PC yet (disk), so Re:CoM, KH2, BBS and the theaters are untested, as is
going back to the launcher and the Steam Deck.

### Later the same day: the other programs

- Extracted and recompiled program 2 (Re:Chain of Memories), 3 (Kingdom
  Hearts II Final Mix), 4 (Birth by Sleep Final Mix) and 5 (the KH1
  theater) with the same settings file; each builds (~350 MB game.dll,
  14-20 min with 4-6 jobs). The launcher finds them in programs/<n>/.
- Re:Chain of Memories, started from the launcher: title (60 fps), new
  game, the opening event with credits, Castle Oblivion, the world card,
  Traverse Town (30 fps there, events 30).
- Kingdom Hearts II Final Mix: title, new game, the opening movie, the
  prologue's events, Roxas in Twilight Town's first field at 60 fps.
- Going back: BACK on a game's title returns to the launcher (its cursor
  where it was) and a game starts again from there. Before, each program
  started the next as its own child and waited: three switches left three
  processes of ~4.6 GB each. Now a later program hands its ExecuteProgram
  request back to the first process (SWRC_NEXT_REQUEST) and ends, and the
  first starts the next: never more than two. The later programs write
  into the first one's log (they inherit its output, no --log of their
  own), so last_run.log holds the launcher's lines, then the game's, then
  the launcher's again.
- Kingdom Hearts II: Roxas did not walk at first; the tutorial messages
  at the top lock the controls until they are gone (as made), then the
  stick, jump (B) and camera (right stick) work. No quirk needed.
- Birth by Sleep Final Mix: "No system data found" (a first start), the
  logos, the opening movie, title, new game (mode, rumble), the opening
  events (Terra/Aqua, Destiny Islands, Ventus's Dive to the Heart) in 3D.
- The KH1 theater (program 5): KH1's title, THEATER, Play all: the
  chapters play (60 fps); the launcher's own 358/2 Days theater plays too.
- Saving: the launcher's GAME SETTINGS (colour filter changed) wrote
  config1525.dat into the title's save folder; Birth by Sleep made its
  save file (KHBbSFM.png, a PNG holding the data) at its first start. A
  real in-game save (a save point) is not tested yet.
- KH1's title A: not reproduced now with the scripted presses (A at once
  on NEW GAME, then the difficulty, camera and rumble, all with A only).
## Mario Kart 8 Deluxe: Linux menu movies (20 December)

The title-paced movie path could signal output before its decode job had
finished. The game then found no buffer, and a picture produced later had
no event left to wake it. Each title-paced submission now waits up to 100
ms for its own job; a late worker signals newly available output and
returns zero-picture inputs. The Linux H.264 decoder also drains and
retries when libavcodec returns EAGAIN instead of dropping that packet.

## 0.3.7: Skyward Sword HD opening stall, Smash handheld players (21 December)

Skyward Sword HD's software audio (0x9033500) divides a stream position by
the frame size into a target ring frame, then advances [state+0x148] until
it equals that target, wrapping at [state+0x144]. A target equal to the ring
size never matches, so the loop went round the ring with the sound mutex
held; with the CPU loaded that took minutes. A hook at main+0x102f504 (1.0.1
build ID only) aims target == ring at frame 0 and replaces any larger
target with the current frame. 19 of 20 busy runs hit target 9 of ring 9, 3-12
times. 40 busy-CPU opening runs, no stall (before about 1 in 5). Emulated
cores (1 stall in 6) and pausing the renderer (3 in 15) did not fix it.

Smash counted the Handheld npad, which mirrors player 1 in handheld mode,
as a second player. input::no_handheld() keeps it disconnected for Smash.


## Groove Coaster 1.0.22 (21 December, branch groove1022)

The newest update, 1.0.22 (version 1441792), main build ID
CFB78C2488245FF68DD4F34C498D708AAA48CB7E. Nothing in the runtime or the
hooks is keyed to the old build (the quirks go by title id), so it only
needed its row in the support table: 1.0.22 is now the recommended update
and 1.0.21 stays allowed. Recompiled 68202 functions (1.0.21: 68203).
Played on the PC from a 1.0.21 save: the title, the main menu, Solo Play,
Lemon (Easy) to its clear, and a DLC song (Dempagumi.inc pack) to its
result screen, at 60 fps (dips only while loading) with sound throughout.

## Shared shader caches in Homeport (21 December, branch warm)

The shared warm-up lists (20 December) now have a server built in and a
plainer setting. Still off by default.

- Setting: on the setup page under the library's "Keep Homeport's settings
  in its own folder", "Share shader caches with other players", with one
  line: only the list of shaders each game built, for that game and
  version; no saves, no game files, nothing about you or your computer.
  The server field is gone from the window.
- Server: `warmshare::DEFAULT_SERVER` (Homeport's), unless the setting file
  names another (`swrc-gui --warmshare on URL`; `--warmshare on` alone goes
  back to Homeport's) or `SWRC_WARMSHARE_URL` is set (for testing; it wins
  over both). When it isn't Homeport's, the window says which.
- Downloads: unchanged, the game fetches at start on its warm-up thread
  and checks every key against the GPU. A downloaded list is now refused
  over 64 MB and cut at 100 000 keys (the server's own cap).
- Uploads: at most one per game every 30 minutes (`UPLOAD_EVERY`,
  pipelines.sent-at in the shader cache, written on every try so an
  unreachable server isn't asked after each session); in the background
  as before, a failure one log line. The command line's `upload` isn't
  held back.
- Server protocol: unchanged.

Tests: robustness of downloaded lists (empty, HTML error pages, gzip bytes,
not UTF-8, deep nesting, every cut of a good answer, wrong format, junk
keys dropped one by one, the key cap) in swrc-profiles; server choice and
the upload interval in swrc-gui; and an end-to-end test in swrc-gui
against a swrc-warmshare started in the test on 127.0.0.1 (temp data
folder, 2 uploaders): two players send, one uploader isn't served, the
second makes the keys both sent (and only those) appear, a player that got
keys from the server sends nothing back, refused and unreachable sends are
errors that leave the keys for next time.

## Kingdom Hearts HD 1.5+2.5: saves, the theater opening, KH1 on its own (21-22 December, branch khhd)

- KH1 in-game save: new game, the Dive to the Heart, Destiny Islands
  (Selphie, Wakka, Tidus), the Aurora station's save point, saved in
  slot 01. After a full restart the Load menu showed it and loading put
  Sora back on the save point.
- How KH1 writes its save: the save menu only keeps it in memory. A
  background thread writes KHFM.png when ten minutes (602 s) have passed
  since the last write and something changed, and on an exit request:
  the game holds LockExit, writes, then UnlockExit. Closing the window
  (or --exit-after-frames) right after saving keeps the save
  (SWRC_SAVELOG=1 shows "exit held back", the write, "exit allowed").
  No runtime change was needed.
- Birth by Sleep: new game to Ventus playable in the Land of Departure.
- The KH1 theater's opening (Simple and Clean) froze on one picture for
  about two minutes while its music played on. Movie pictures were timed
  by the wall clock, which ran ahead of the decoder; the game waits for
  each picture's own time, so it took few and held one. A quirk now hands
  KH's movie pictures in order with their own times (set_title_paced, as
  Mario Kart 8 Deluxe): the opening plays through at 60 fps into the
  chapters, and BbS's opening movie still plays to its title.
- Not tested yet: in-game saves in KH2 (first save point is on Day 2)
  and Re:Chain of Memories; the Steam Deck.
- KH1 started directly (program 1 without the launcher, as on a Steam
  Deck without the launcher's 16 GB RomFS) crashed before its first frame
  (strchrnul from 0x801f24c: a file system device table walked past its
  end). KH1 opens program 0's RomFS (SettingMenu, Mare); with no
  SWRC_PROGRAMS_BASE the runtime took programs/1 as program 0's folder
  and handed KH1 its own RomFS. fs::programs_base now finds program 0's
  folder above programs/<N>/: KH1 started directly reaches its logos at
  60 fps on the PC. A Deck still needs program 0's romfs.bin there.
- Start-up checks with this build: ACNH ~30 fps, Shield ~30 fps (two dips
  while other jobs ran), Smash 60 fps; all exit 0, pictures right.
- KH2 in-game save (22 December, rc040 build): new game, Roxas's first
  day (the shops, the Struggle with Seifer, the woods, the Dusk at the old
  mansion), day 2 at the Usual Spot, saved in slot 01. KHIIFM.png was
  written about seven minutes later (the same ten-minute rule as KH1).
  After a full restart (menu, KH2, Load) slot 01 was listed and loading
  put Roxas on the Usual Spot's save point. Re:CoM to Traverse Town again
  on the same build. Not tested: saving in Re:CoM and BbS.

## Kingdom Hearts HD 1.5+2.5: Start with (22 December, branch khstart)

- Homeport can start one of the collection's games directly instead of its
  menu (program 0): **Start with** in the game's menu (right-click, More,
  full screen's menu: "Start with: <now>…"; full screen shows the choices
  as a menu like Homeport version, the window as a dialog) and in Advanced
  on the game's page, above Mods. Kept in start.json in the game's folder;
  only games with more than one program (games::PROGRAMS) get it, only
  prepared programs can be chosen, and a deleted or missing program falls
  back to the menu, the default. Offered: KH1 FM (1), Re:CoM (2), KH2 FM
  (3), BbS FM (4). The Theater (5: 358/2 Days, Re:coded) is left out: it
  plays the movies the menu picks for it. games::play_args passes
  programs/<N>/recomp/<module> and programs/<N>/romfs.bin; `swrc run`
  already finds program 0's folder above it (fs::programs_base), so no
  new runtime flag. Steam shortcuts and desktop shortcuts follow the choice
  (they start through `swrc-gui --launch`, i.e. play_args).
- swrc run: a program started directly gives its own index (from its
  programs/<N>/ path) as the previous program when it hands over to
  another one (GetPreviousProgramIndex), instead of 0.
- Not done: a Prepare option that keeps only a reduced program-0 RomFS
  (SettingMenu.hed/.pkg, ~1 GB, as tools/romfs_mk.py in the KH rig makes)
  to save ~15 GB on a Deck. KH1 started directly plays its title with
  such a RomFS, but the menu itself needs the full one, and every game's
  "back to the menu" (ExecuteProgram 0) starts the menu: with the reduced
  RomFS that would break, so it would need the menu hidden from Start with
  and going back turned into quitting, plus a check of which files each
  game reads from program 0 (KH1 reads SettingMenu and Mare; KH2, Re:CoM
  and BbS not checked). Left for later.
- Checked on the PC with this build, started as Start with does
  (programs/<N>/ module and RomFS, no SWRC_PROGRAMS_BASE): KH1 FM to its
  title (New Game / Load / Theater / Back) at 60 fps; KH2 FM to its title
  at 60 fps; KH1 started directly, Theater on its title -> program 5 (the
  KH1 theater) plays a chapter; KH1 started directly, Back on its title ->
  the collection's menu starts (its Cloud Version question, as on a first
  start). Re:CoM and BbS started directly not run.

## Homeport 0.3.8 (21 December 2026, hotfix from 0.3.7)

- Skyward Sword HD's sound: its audio renderer runs at 32 kHz (the only
  tested game that does) and its 160-sample frames went to the 48 kHz output
  as they were, so the sound ran 1.5 times fast and the output ran dry a
  third of the time ("ran dry (320 of 480 frames)"). audren_engine.rs now
  converts other rates to 48 kHz (linear, carried across frames). Deck,
  Link's room cutscene: 66% -> 95% of real-time game sound; PC title music
  66% -> 99% (measured from the sound dump, the movie player's own stream
  left out).
- Groove Coaster 1.0.22 (branch groove1022): see its own section.

## Kirby and the Forgotten Land: a first play without shader stalls (22 December, branch kirby-drawdist)

A Steam Deck player on 0.4.0 still saw things flicker the first time they were
used and dips to 16-25 fps until "the shaders" had loaded.

- Prepare translated none of Kirby's shaders: they are in .bfsha archives
  (not read) and in HAL's .cmp files (a 32-bit size, then zstd or an LZ4
  frame; models carry shader archives of their own), and 15 in the
  executable. Every shader was translated while playing (100 ms to 2 s each
  on the Deck), and with no translations the warm-up list could build none of
  its 4,423 pipelines ("0 of 4423 warmed"). The files hold 27,288 programs;
  the game draws with ~2,500. Prepare now reads .bfsha, .cmp and main.elf
  for games with a list of the programs they use (games/shaders: keys from
  our own play, 2,520 for Kirby, 2,507 found) and translates only those.
- Shader variants (a program translated for its draw state: integer vertex
  inputs or colour targets, unsigned-float targets, the alpha test) were
  never made at Prepare. The runtime now writes each one it translates to
  shader_cache/variants.list ("<program key>\t<extra fields>"), and Prepare
  translates those and games/variants (Kirby: 1,140; their three distinct
  extra-field sets were recovered from the variant keys' hashes).
- swrc prebuild: builds the warm-up list's pipelines and the shader
  libraries with the driver on all threads but one and saves the pipeline
  cache; swrc shaders runs it (a process of its own) for PREBUILD_TITLES
  (Kirby; SWRC_PREBUILD=1 any game, 0 none). Deck 13 s, PC 23 s for 4,423.
  Prepare's shader step on the Deck: 118-167 s in all.
- Steam Deck, handheld, empty Mesa cache, a save from world 1 into Point of
  Arrival and standing at the first ladder (4,000 frames), slow frames are
  those over 45 ms:
  | cache after Prepare | stall time in all | worst frame | entering the stage |
  |---|---|---|---|
  | 0.4.0 (nothing translated) | 7.3 s | 3.1 s | 3.1 s (168 shaders) |
  | + shaders and variants | 7.8 s (4.7 s at the title: 177 translations read from the SD card) | 4.7 s | 0.6 s |
  | + prebuild | 2.4 s | 0.57 s | 0.57 s |
  A warm second run of the same route: 1.2 s (boot only). New game to the
  beach with all three: 1.6 s of stalls in play (worst 1 s: one compute
  shader Prepare does not find, cs_ed84e6fa0c605ab5ee817e21); the load
  into the beach (loading icon) froze 1.5-9 s from run to run, with and
  without the change (the game waiting on its own GPU syncs, nvnSyncWait).
- Cold runs with work still building in the background also showed 0.5-6.5 s
  freezes in quiet scenes (all game threads waiting on a condition variable,
  the runtime idle; twice in four runs). None appeared in the prebuilt runs.
  Not proven to be the cause.

## Shaders ready at Prepare for more games (23 December, branch shaders041, for 0.4.1)

The Kirby work above (branch kirby-drawdist) moved onto 0.4.1, then widened.

- Games already prepared get it without a new Prepare: the shader step
  writes shader_cache/prepared.stamp (the step's version for that game,
  swrc-profiles shaderprep.rs). A game whose stamp is older than the
  version there (no stamp: 0) has its shader step run again before it
  starts, from Play in the window or full screen ("Getting the graphics
  ready for a smooth first play (once)", with a percentage) and from Steam
  or desktop shortcuts (`--launch`: a small window, a process of its own,
  `--refresh-shaders`, refresh.rs; output in shader_refresh.log). Only the shader step, not the recompile; a step that
  fails is noted as done so it isn't tried before every play. Version 1:
  Kirby, Echoes of Wisdom, Arceus, Link's Awakening, Animal Crossing,
  Super Mario 3D World, Super Mario Odyssey.
- More shaders found at Prepare:
  - lists of the programs each game draws with (games/shaders, from our
    own play) for Animal Crossing (1,270), Arceus (611), Link's Awakening
    (295) and Echoes of Wisdom (947), as Kirby had. Such games also have
    every other romfs file up to 512 MB read by what it starts with
    (SARC, BNSH, BAHS, or those compressed with zstd, LZ4 or zlib): Echoes
    of Wisdom's are in .arc, .ptcl and .bfsha files (0 -> 947 of 947);
  - programs read a second time as compute shaders (some archives don't
    say): Kirby 2,507 -> 2,520 of 2,520, cs_ed84e6fa0c605ab5ee817e21
    included;
  - the game's shader settings (trimmed control flow for Odyssey and
    BotW, transform feedback for Scarlet, Violet, Arceus and Z-A, the
    Unreal settings, Civilization VII's) now set at Prepare, so its keys
    match the game's (Arceus 602 -> 603 of 611);
  - the step's translations had all been "pending" (the runtime reads its
    settings once and SWRC_SYNC_SHADERS was set after): Arceus made none
    of its 449 shaders and 264 variants. Set first now.
- Variants for every game: those the warm-up list's pipelines need are
  worked out from their keys (integer vertex inputs and colour targets,
  unsigned-float targets, alpha test function and reference; each checked
  against its key's hash). All 12,947 variants in the 17 lists are found
  (test list_variants_are_found_from_the_pipelines).
- Pipelines whose shaders were all translated after the step (of the
  warm-up list): Animal Crossing 598 -> 1,599 of 3,775; Arceus 439 -> 1,027
  of 1,032; Echoes of Wisdom 0 -> 1,083 of 1,083; 3D World 76 -> 862 of
  957; Odyssey 75 -> 963 of 2,455. Those games build them at Prepare
  (PREBUILD_TITLES).
- translations.pack: the step writes all translations into one LZ4 file
  that the game reads at start (Kirby on the Deck: 3,660 in 206-276 ms;
  Animal Crossing 5,411 in 837 ms) in place of thousands of small files.
  The game waits for it (at most 10 s) before translating anything itself.
  In Kirby's Deck runs the change was within run-to-run noise (2.9-9.6 s
  of slow frames with the pack, 3.4-7.0 s without, the slowest frames the
  game's own loading in both); it is kept for the large caches.
- Not found yet: Pokémon Sword/Shield (their loader rewrites each
  program's control section in memory before it is used: strips the NV
  assembly text and changes sizes, so keys from the files don't match;
  14 -> 32 of 279), BotW (16,965 programs read from main.elf and the
  archives, 5 of 4,032 match; cause unknown), Animal Crossing's last 62
  (some are in Park_UBER_All and Park_Proc but with other keys: the game
  may change them before use), Scarlet/Violet (data.trpfs, Oodle
  compressed), Smash (data.arc: none of the kept code found in it raw),
  Mario Golf (one 4.1 GB CRA. archive), Metroid Dread, Unicorn Overlord,
  Civilization VII (formats not known), Tennis (8 -> 27 of 9,056).
- Cold runs, nothing built (PC: an empty NVIDIA cache, sharing off, about
  2 minutes from a save with A pressed; Deck: handheld, an empty Mesa
  cache), seconds spent in frames over 45 ms, rc041's Prepare -> this one
  (with prebuild):
  | game | PC | Steam Deck |
  |---|---|---|
  | Animal Crossing | 38.0 -> 6.5 (499 -> 57 slow frames) | 30.8 -> 33.2 (39 -> 8 slow frames; 62 unfound shaders translated in play, one 15 s freeze) |
  | Echoes of Wisdom | 27.5 -> 3.8 | 7.6 -> 6.0 (shader time in slow frames 5.3 -> 0.2 s) |
  | Arceus | 6.0 -> 2.4 | 7.7 -> 4.1 |
  | 3D World | 5.8 -> 3.5 | - |
  | Odyssey | 14.4 -> 3.6 (worst 8.6 -> 1.2 s) | - |
  | Kirby | - | 7.3 -> 2.4-4.3 (the rest the game's own loading) |
  Prebuild on the PC: EoW 23 s, Arceus 26 s, 3D World 57 s (one fragment
  library the NVIDIA driver refuses; those pipelines wait for the full
  build, as in play), Odyssey 205 s. Deck: EoW 16 s, ACNH 30 s, Arceus 8 s.
  An installed Deck Kirby from 0.4.0, refreshed: 160 s, 925 shaders and
  435 variants added, 6,660 pipelines built.
- Each game started afterwards (pictures checked): ACNH to the island,
  EoW into play, Arceus's opening, 3D World's character select, Odyssey
  in Cap Kingdom, Shield to its title (not changed, shared runtime check).

# Final Fantasy XV Pocket Edition HD: red speckles on edges (23 December)

- Red and orange dots along edges and along brightness contours. The last
  full-screen pass looks colours up in a 1024x32 RGBA16F grading strip (32
  slices, one mip level); its sampler is linear with mip nearest, so the
  forced anisotropic filtering applied. Where blue crosses a slice between
  two pixels, u jumps and the filter averages neighbouring slices: the same
  fault as Pokémon BD/SP. Same quirk (vk::set_plain_flat_textures).
- On the Deck: speckled at 4x, clean with SWRC_ANISOTROPY=1 and with the
  quirk (other textures still filtered). NVIDIA: clean at 4x, speckled at
  16x, the PC's default in a window.
- Why it was missed: headless runs never read the settings file
  (Devices::new is only made with a window), so a run with "anisotropy = 1"
  in SWRC_SETTINGS still filtered at 4x, and headless PC runs aren't at the
  PC's 16x. SWRC_ANISOTROPY=<n> now sets it for any run.

# Pokémon Shining Pearl: "pale colours" are the console's own (23 December, branch bdsp-colour)

- No fault and no code change. The note came from comparing a morning
  picture with one deep-green website picture of unknown origin. Against
  launch-week Switch footage of the same views at the same time of day the
  colours are the same (mean RGB; ours at 16x filtering):
  - afternoon, Twinleaf Town, lawn 141,191,96 on the console, 141,190,93
    ours; path 183,148,86 and 182,144,85; mean saturation 142 and 142.
  - night, lawn 78,129,87 and 76,131,91; path 123,102,85 and 126,106,88;
    saturation 108 and 108.
  - bedroom, rug 247,173,59 and 247,174,60.
- The game changes its grading by the hour: at 7:00 and 9:00 the town's
  mean saturation is 95, from noon 142. Morning footage is as pale (93-108).
  Its bright tones are 5-9% brighter than ours, but that recording is also
  5-6% brighter than another console recording in the same indoor room, so
  most of it is the recording. No second morning recording was found.
- The first battle was compared with an older 4x picture only: same look,
  grass 97,166,107 ours and 92,174,104 in that same bright recording.
- To compare, set the in-game hour with SWRC_TIMEZONE (a POSIX string such
  as XXX+7). Never judge a day/night game's colours without it.

# Kirby and the Forgotten Land at 60 fps (23-24 December, branch kirby60)

- The engine steps by measured time (in 60ths of a second, averaged over
  four frames), and its stage scripts already know Fps60. With the setting
  on, four bytes of basil/Scn.bin are read as other values
  (quirks::kirby_sixty, fs::edit_file; nothing on disk changes): the start
  mode, the mode set when the pause menu closes (the game's own pause menu
  runs at 60 and went back to 30 after it), and Shotzo's and Gigatzo's aim,
  which counts 30 updates. Those scripts are the same bytes in 1.0.0 and
  1.1.0; only 1.0.0 was run. nxnative described the controller script.
- Scripts that still count updates: Sir Kibble's cutter effect, the car's
  wall hits during a boost, the parade car's culling. A few turns are
  smoothed per update (queueing Waddle Dees, a big water enemy on a slope,
  the Warp Star's camera). Left alone; not looked at in play.
- Below 20 fps the game slows down, at 30 as at 60: a step is at most three
  60ths.
- PC, the same buttons by the clock, 30 against 60: jumps the same height
  (3.389 / 3.391 held, 2.550 / 2.550 tapped, from where Kirby stood) and
  time in the air; the beach scene's cut at 21.3 and 21.2 s and its sound at
  the same offset throughout; 104 s from the beach to the first building,
  pictures every 4 s: Kirby in the same places.
- Played at 60 by steering (PC, headless): the town's fight, the world map,
  Downtown Grassland with the vending machine (Mouthful Mode), cannons that
  fire straight ahead, most of a fight with Wild Edge (three hits on him,
  not beaten). A save made at 60 loads with the setting off: the game's own
  rate reads 30 and no byte is changed.
- Steam Deck, headless: 16.7 ms a frame on the beach, in the forest and in
  the early town; the first city street 43-50 fps handheld and 40-45 docked.
  About 920 draws in 65 passes; recording and submitting them takes 12-13 ms
  handheld, the GPU 4.5 ms. Graphics memory at most 1.4 GB.
- Shield and Animal Crossing start and hold 30 fps with this build (fs.rs,
  input.rs and nvn/cmd.rs are shared).
- Test traps: live.bmp written to the SD card every 60 frames stalled the
  Deck 200 ms each time; + presses to skip a scene leave the pause menu open
  or shut by chance, so a scripted route must close it first.
- Not tested: timed missions, the cannons that turn, a boss to the end, two
  players at 60, later stages, a real window in Game Mode, 1.1.0 in play.

## Mario Kart 8 Deluxe: shaders ahead of the first race (25 December, branch mk8d-list)

A player's game stats showed 4,800 shaders made in a 30-minute first play
on Linux, with 82 freezes of up to 5 s. Prepare's shader step found 10
programs in the whole RomFS: MK8D had no list, and keeps its shaders where
the step didn't look.

- Where they are: the agl/gsys resources and TurboAppPackage in plain
  .sarc files (2,786 programs, read since the stats044 patch), a BNSH
  inside every .bfres, course_model.szs (Yaz0 over a bare FRES, no SARC:
  the archive path found nothing) and effect files (.ptcl), and 37 in
  exefs/main.elf (read for list games). Found by SWRC_SHADER_HUNT on the
  code a cold race kept (SWRC_KEEP_SHADER_CODE). In all 68,795 programs,
  25,315 alike.
- The game changes their control sections once loaded: of a race's ~1,000
  programs only ~23% match a file's key exactly, all by alike key. Each
  model carries its own copy, so play keys keep growing with the random CPU
  drivers (1,804 after four races) while alike keys stop (573, 670, 702,
  703).
- Prepare (MK8D only, with its list): models and effects read, only listed
  programs kept, one of each alike (play adopts by ALIKE); variants and
  pipelines lists from five races; prebuilt (2,045 of 2,479); step version 1.
  115 s on the PC, cache 258 MB.
- PC, headless, from save to Grand Prix 150cc Mushroom Cup, EMPTY driver
  cache: before, 1,350 shaders translated in 15,000 frames (453 in the
  race), slow frames 9.2 s; after a fresh Prepare, 9 in 21,000 frames
  (race 1 whole and the start of race 2, Water Park), slow frames 2.8 s,
  worst 0.8 s.
- Only Mario Kart Stadium and the start of Water Park are in the lists:
  other courses' models and effects are translated when first seen (Water
  Park's start made 153 with an earlier list). More races, or translating
  every alike program (about 25,000), would cover them.

## Tokyo Mirage Sessions: "Tsubasa can't be reached" was a route, not a bug

For two days the story seemed to stop in Daitama OBS: Tsubasa stood between
two railings, the player slid along straight invisible limits and could not
get to her, and a 32-bit recompiler bug in the collision code was suspected.
Nothing was wrong.

- The field's collision file (f002_01.atcol inside model.apak, 131 KB,
  "MCol": 1,862 points, 615 triangles, a six-level quadtree) draws the
  audition queue as one closed obstacle about 6.5 units wide. Her talk box
  is on the far side of it. The route is around the queue: right along the
  hall fence to its east end, up the corridor, around the queue's end and
  back along its other side. Drawing the triangles from above showed it at
  once.
- The player keeps 6.5 units (radius 4.5 + 2.0) from walls, so every
  "straight limit" was a wall plus 6.5. Spots tried by writing the position
  were inside that margin, where the player can turn but not move.
- An earlier look decoded the wrong archive entry (the 33 MB .bfres) as the
  collision file. In an APAK each 64-byte entry is hash, offset, size,
  padded size, alignment, then the name at +0x20.
- Checked with the released 0.4.10: walking the route from the hall,
  "Talk", her event with its choice, a save, the Mirage scene and the
  audition, the dark hall, the gate and the first steps in the Idolasphere
  (Daitama Upper Lv., Touma's Topic). No code changed.

Lesson: before suspecting the recompiler for "can't walk there", draw the
game's own collision data and compare it with the limits seen.

Checked again the way a player gets it (26 December, late): the app's
Prepare steps with the released 0.4.10 swrc.exe and no developer switches,
into an empty folder. 20 minutes 10 seconds: extract 778 s (a 12 GB dump
on a network drive), shaders 107 s (12,676 programs, none failed),
recompile 17 s (78,215 functions), build 302 s (158 C files, a 102 MB
game.dll), 13 GB in all. With that game.dll and the released swrc.exe,
from a save at the east end of the hall fence: the walk around the queue,
"Talk", her event, a save, the Mirage scene, the audition and the attack,
the dark hall and a save (one run of 20 minutes), then from that save the
"Main Menu and Saving" box, the gate, and the Idolasphere with a save. The
same positions and pictures as with the older game.dll; no fatal error.
The first battle was left out on purpose (the user's call: community
testers will report on it).

## Super Mario Galaxy (Nintendo Switch, 2025): bring-up (27 December, branch galaxy-0411)

Title 010099C022B96000 with update 1.3.1 (v327680), no DLC. It is Nintendo's
Wii emulator ("hagi") with the game's code compiled ahead of time
(hagi.config: Statifier true, Jit false): main is 6.3 MB of code with 3 GB
of zero-filled memory for the emulated console. It draws through Vulkan,
like Kingdom Hearts: 99 vk* imports from subsdk4, the console's Vulkan
driver. subsdk3 is the OpenGL driver, subsdk1 the shader compiler; together
the three are 76 of the 92 MB of code and nothing else reaches them.

- **Recompile:** without settings 306,121 functions, 2.8 GB of C in 712
  files with a 78 MB one (driver code). The new setting `unused_modules`
  (games/010099c022b96000.recomp.toml: subsdk1, subsdk3, subsdk4) leaves all
  code of such a module out: only its `hle` functions stay, and its start-up
  and shut-down functions (DT_INIT, DT_FINI and the two arrays, which rtld
  calls) return at once. 97,983 functions, 487 MB of C in 144 files; the
  recompile takes 40 s and the game build 7 minutes with 4 jobs.
- **Image file:** swrc_image.bin was 3.2 GB, read and copied whole at every
  start. emit.rs now writes an image with 64 MiB or more of zero pages in
  runs of 1 MiB or more packed ("SWRCIMG" header, a list of pieces):
  132 MB. swrc-runtime/src/image.rs reads both forms; the loader copies
  piece by piece. No other game's image has that much zero memory, so
  theirs are written as before.
- **First start:** the game opens its save folder's cache directory as a
  file; Windows refuses that with "access denied", which went back as an
  unknown fs error and the game stopped (result 0x7d002). OpenFile on a
  folder now answers "path not found", as the console does.
- **Vulkan (vkhle.rs):** vkGetInstanceProcAddr and vkGetDeviceProcAddr
  (they answer the replaced functions' addresses), vkGetImageMemory-
  Requirements2, vkGetPipelineCacheData (empty: the game then stores
  nothing), vkMergePipelineCaches. The surface now lists the INHERIT
  transform: the game asks for it and gave up (an undefined instruction in
  its error function) when it wasn't supported.
- **Device lost:** after its pipelines were built the first frames lost the
  device. The emulator uploads a texture when it is ready, also between two
  draws of a render pass: barriers and vkCmdCopyImage inside the pass (found
  with ana/vktrace.py over a SWRC_VK_TRACE log: 2 of 469 copies). The
  console's driver takes that. For this title (quirks.rs) vkhle now ends
  the pass before such a command and begins it again before the next draw,
  with a twin of the render pass that loads and stores every attachment
  (`passes` in vkhle.rs).
- **Pointer:** the file select needs the star pointer, which the game aims
  with the controller's motion sensor. The right stick turns the controller
  (input.rs stick_gyro, as for Origami King) at 0.07 turns a second: the
  picture is about 0.075 turns wide for the pointer, so the usual 0.35
  crossed it in a quarter of a second. The game snaps the pointer to a
  button near it and hides it after a second without movement.
- **Shaders:** `swrc shaders` finds none. The game builds about 3,300 shader
  modules and 2,240 pipelines itself at every start, from its own list
  (romfs data/database/pip/pipelineDB.pip), behind "Initializing
  system...": nothing is built during play. The PC's driver keeps them in
  its own cache, so later starts show the title after 400 to 500 frames.
- **Result:** title, file select, new file, the storybook opening and the
  Star Festival at a steady 60 fps on the PC; sound from the title on with
  no gaps (SWRC_SOUND_DUMP). Animal Crossing and Shield boot as before.
- **Open:** the pointer shares the right stick with the camera (a mouse or
  a touch pointer would be better: the game also takes taps in handheld
  mode, and the runtime reports no touches yet); the castle attack and
  Gateway Galaxy; the movies (.webm through nn::movie in subsdk0, and
  .thp); the second player; the Steam Deck; passing the host's pipeline
  cache through vkGetPipelineCacheData so the game keeps it in its save;
  the recompiler holds several copies of the 3.2 GB image in memory.

## Super Mario Galaxy 2 (Nintendo Switch, 2025): bring-up (27 December, branch galaxy2-0411)

Title 0100FD8022DAA000 with update 1.3.1 (v327680), no DLC; main's build ID
7FF9F6FE... The same program as Super Mario Galaxy: the same eight modules
(subsdk1, 3 and 4 are the unused graphics software), hagi.config, a
pipeline list in the RomFS. Extract 5 minutes, recompile 30 s (100,408
functions, 508 MB of C in 157 files, a 134 MB packed image), game build
6.5 to 7 minutes with 4 jobs. `swrc shaders` finds none.

- **Settings:** Galaxy's recompile settings are built in for this title id
  too (swrc-cli BUILTIN_CONFIGS), and quirks.rs gives it the same two
  settings (render passes split around the texture uploads inside them, the
  right stick as the star pointer at 0.07 turns a second). With those it
  booted first try: "Initializing system..." for 47 s on the first start
  (10 s later), title and file select at 60 fps.
- **Small picture in the corner:** after "Start" the storybook level was
  drawn 1200x960 in the top left of the 1920x1080 picture, with the file
  select's last pixels around it. The emulator draws some scenes into a
  part of the swapchain image (1104x816 for a moment in the file select,
  1200x960 for the whole storybook level) and calls nn::vi::SetLayerCrop:
  the console's display stretches that part over the screen. The SDK
  function passes the crop to the layer's buffer queue, which belongs to
  the Vulkan driver that isn't there. Now `_ZN2nn2vi12SetLayerCropEPNS0_5LayerEiiii`
  is in the recompile settings' hle list and vkhle.rs keeps the crop; a
  present with a crop blits that part (linear) over an image of the
  swapchain's size and reads the picture back from there. Super Mario
  Galaxy imports the same call, so it needs this too once a scene uses it:
  prepare it again (not rerun here).
- **Result:** from a new file: icon, mode, the storybook level with its
  2D walk, the star bit and spin lessons, Bowser's attack, then free 3D
  play in front of the castle with the Luma: a steady 60 fps on the PC
  (median 60.0, 90 % of the two-second windows at 59.9 or more). Sound
  from the title on (SWRC_SOUND_DUMP: no silent second outside loading).
  Continuing the file after a restart works.
- **Shared code:** vkhle's present is unchanged for titles that don't list
  the call. Kingdom Hearts 1 (title, New Game menus, opening movie), Animal
  Crossing and Shield were booted with the final build. Before the change,
  Kingdom Hearts 1 was also checked with galaxy-0411 54fa9efc: its
  recompiled C is byte-identical to 0.4.10's, and it plays the same.
- **Open:** Sky Station Galaxy and the first star; Starship Mario; movies;
  the pointer shares the right stick with the camera; the second player;
  the Steam Deck; Prepare through the app (only the CLI steps were run).

## Super Mario Galaxy 1 and 2 for 0.4.13 (27 December, branch galaxy-0413)

Both games rebased onto 0.4.11 and moved from UNRELEASED to supported
(base v0 + update 1.3.1, the build IDs as before). Lighter checks, as agreed:

- **Prepare as a player gets it:** Homeport's own Prepare steps (the list in
  swrc-gui's commands for Prepare), with no developer overrides, for Super
  Mario Galaxy: version check passed, fonts, extract 268 s, shaders (none),
  recompile 28 s (SetLayerCrop in the hle list), build 225 s (144 C files,
  123 MB game.dll). About 9 minutes of work.
- **Super Mario Galaxy** from that folder: a new file from an empty save
  (create, icon, Regular Mode), the storybook (+ skips it), the Star
  Festival at 60.0 fps; after a restart the file is there and loads.
- **Super Mario Galaxy 2:** its file continues into the storybook level at
  60.0 fps with the final build, the crop stretched right.
- **Steam Deck:** Super Mario Galaxy 2 (Linux build from WSL): the title and
  the file select at 60 fps, 1.2 GB of graphics memory at most.
- Animal Crossing and Shield boot at 30 fps with the final build.

### Local multiplayer on the Steam Deck (28 December, padfix-0415)

Report: Mario Tennis Aces 2P/4P Free Play on a Deck in Game Mode, 0.4.11:
Connect controllers every 5-30 s, both players "Steam Virtual Gamepad", P2
back to "press a button".
- In Game Mode every pad is a Steam virtual gamepad (evdev 28de:11ff,
  version 1, name "Microsoft X-Box 360 pad N", N = Steam's slot): gilrs
  names them all "Steam Virtual Gamepad" with one UUID. Settings (by
  UUID) merged them. Steam also leaves the real pad visible next to its
  virtual one (a uinput test pad got "pad 1" and stayed listed itself);
  Steam sets SDL_GAMECONTROLLER_IGNORE_DEVICES and SteamVirtualGamepadInfo
  for games so SDL hides the real ones and names the virtual ones.
- The popups: handheld mode makes player 1 also the Handheld npad, and
  Tennis, seeing the handheld controls and another controller at once,
  calls the controller applet again and again. PC headless, two players:
  handheld 44 one-controller requests in 7 minutes (1P Free Play), 27
  two-player requests with 2P chosen; docked 0. On a console the applet's
  answer disconnects the controllers not chosen.
- Fix: padslots.rs (key = UUID + Steam slot, places kept by key, 5 s
  grace with the player still connected, real pads behind Steam's hidden,
  names from Steam's slot file, equal names numbered) and, for Tennis
  only, the applet answer leaves No1..No n connected (handheld only when
  it is the one chosen; SWRC_APPLET_KEEP_ALL=1 off).
- Deck (windowed, fake Steam pads 28de:11ff that Steam ignores; real
  Steam-taken test pads can't be pressed: Steam's own UI gets the
  presses): old build 70 requests in 4 minutes of menus; fixed build 2
  requests in the whole run (the two the player asked for), join screen
  "Xbox controller 3/4", split-screen match, each virtual pad re-created
  mid-match without a request.

## Super Mario Galaxy on the Steam Deck: torn characters (28 December, branch galaxydeck-0417)

A player's Deck (0.4.15) showed Mario as a huge stretched blue shape in the
Star Festival, a long line from a Toad, the sky bending as she moved;
cutscenes and the same game on her PC were fine. Reproduced on our Deck
(RADV, Mesa 26.x) with a Linux build of Galaxy 1 (recompile + game.so
built on the Deck in distrobox, 13 minutes).

- **Ruled out:** buffer limits (SWRC_VKHLE_AMD_LIMITS=1 tells the game
  RADV's 4 GB / 4-byte values on the PC: fine); robust buffer access (the
  game enables it; SWRC_VKHLE_NO_ROBUST=1 on the Deck: still torn); vertex
  formats against shader input types (SWRC_VKHLE_INPUTS_LOG=1: all 51
  combinations match; positions are R16G16B16_SSCALED with stride 6,
  matrix indices R32G32B32_UINT); RADV_DEBUG=nongg,nonggc +
  ACO_DEBUG=noopt,novn,nosched: still torn.
- **Cause:** the emulator's vertex shaders (SWRC_VKHLE_DUMP_SPV=dir) keep
  the console's matrix memory in an array of four uniform buffers of 16
  rows and read `ubo[idx / 16].row[idx % 16]` with the vertex's matrix
  index: a descriptor array indexed per vertex, without NonUniform.
  NVIDIA takes that; AMD makes the index uniform (first active lane), so
  in a skinned draw most vertices got another buffer's rows.
- **Fix (vkhle `nonuniform`, quirks.rs for Galaxy 1 and 2):
  vkCreateShaderModule adds the NonUniform decoration to access chains
  into a Block/BufferBlock descriptor array whose index isn't a constant,
  plus ShaderNonUniform, UniformBufferArrayNonUniformIndexing (and the
  storage buffer one when needed) and SPV_EXT_descriptor_indexing (the
  game's SPIR-V is 1.0); vkCreateDevice enables VK_EXT_descriptor_indexing
  with shaderUniformBufferArrayNonUniformIndexing (only when the game's
  chain has no 1.2 or descriptor indexing features itself). 199 of 1,484
  vertex shaders have such a read. SWRC_VKHLE_NONUNIFORM=0/1 turns it
  off, or on for any vkhle title.
- **Result:** Deck: Mario, the Toads and the sky right in the Star Festival
  (walking, camera turned), 60 fps as before. PC: the Star Festival as
  before, 60 fps. Other games don't use vkhle's new paths (all off unless
  the quirk or an environment variable turns them on).

## Super Mario 3D All-Stars: bring-up (27 December, branch sm3das-0413)

- **The title:** a launcher (program 0, NVN) that starts the games with
  ExecuteProgram 1-3 and hands each 16 bytes (language and two floats).
  Prepare converts all four (about 32 minutes of work on the PC; 6.6 GB).
  The update patches every program (extract takes program n's patch from
  the title's one update).
- **Sunshine (...002):** Nintendo's GameCube emulator ("Hagi") with the game
  compiled ahead of time into romfs MarioSunshine.nrolz (LZ4), taken out at
  Prepare and converted with the rest. The emulator has its own
  setjmp/longjmp (no symbols) and switches between task contexts by
  jumping through saved buffers; hagi.rs runs each context on a host fiber
  (recompile settings `setjmp`, `setjmp_slots` for the game code's calls
  through the emulator object's field 0x8f0, and `hle_at` to replace
  functions by address). A buffer refilled for a new task starts a new
  context. 30 fps, as on the console. On the file select Mario must stand
  under a block (stick) before A jumps into it.
- **Galaxy (...003):** the Wii emulator as a 32-bit program. vk32.rs converts
  Vulkan's 32-bit structures (tables generated from ash by
  tools/gen_vk32.py). Device memory comes from an arena over every free
  range of 64 MB or more below the heap, mapped at start (one range was
  too small and lost the device). Unused modules' start-up functions
  return at once. 60 fps; the file is kept across restarts.
- **Super Mario 64 (...001):** an N64 emulator that generates code as it
  runs (jit:u + EmuSystemJITPlugin.nro). It creates its Vulkan device and
  then waits for good, before reading any file. Not started yet.
- **Super Mario 64, Dec 28:** the wait was not the JIT. Its render thread
  asks vkGetInstanceProcAddr for vkCreateDebugReportCallbackEXT and calls
  it without a null check; vkhle gave 0, the thread jumped to 0 (the
  runtime's thread-exit address) and ended silently, and the main thread
  waited for its job forever. vkhle now hands out stubs for the three
  VK_EXT_debug_report functions, and a call through a null pointer is
  logged. Then nn::jit: the SDK's nn::jit functions are replaced (the
  title's recompile settings list them) by jit.rs, which maps and links
  the plugin NRO (recompiled as a late module) and calls its exports as
  jit:u would, with the game's work memory as code memory (same address
  on both sides). The plugin compiles MIPS to AArch64 (14 MB at start,
  then small blocks); calls into that range end in host_missing, which
  runs them in jit/a64.rs, an AArch64 interpreter (calls out of it run
  recompiled code). The code is mostly constants, loads/stores on the
  emulated CPU struct and calls to recompiled helpers, so the interpreter
  costs little: 29.4 fps. One more: SM64 ends its setup command buffer,
  submits it, and keeps recording barriers into it; the PC's NVIDIA
  driver crashed. vkhle begins such a buffer again (its last flags).
- **Other projects:** yuzu found the games need the pause-menu web page kept
  open (we hold it open, hidden); Ryujinx's tracker has SM64 crashes on
  launch from the menu.

### Super Mario 3D All-Stars for 0.4.17 (28 December, branch sm3das-0417)

sm3das-0413 merged onto rel-0416 (ce2290f6); conflicts were only lists both
sides added to. Checks with the merged build:
- **Fresh Prepare as the app does it** (the command list in swrc-gui, no
  developer overrides, programs 0-3): every step exited 0; extract about
  100-180 s per program, builds 2 min (launcher) to 17 min (Sunshine);
  6.6 GB after remove-build-files. (The script was stopped once between
  the Galaxy build and remove-build-files to free the build lock; the last
  step was run by hand.)
- **Launcher → Super Mario 64:** A on the menu, ExecuteProgram 1, the SM64
  title at 30 fps, a new file onto the castle bridge.
- **Sunshine** (program 2 run directly): the opening onto Delfino Airstrip,
  Mario swimming, 29-30 fps.
- **Galaxy** (program 3, the earlier save): file 1 with the stick pointer,
  the storybook, the Star Festival at 60.0 fps.
- **Super Mario 64 course:** not reached. About 30 minutes in the hall found
  the "1" star door (needs a star) and the entrance hall, not Bob-omb
  Battlefield's door. Mario64.sav was byte-identical after every run (the
  game saves on a star), so saving and continuing are untested.

### Super Mario 64's white title head on the Steam Deck (29 December, branch sm64head-0420)

On the Deck the title's Mario head was plain white (PC fine, gameplay fine
on both). Not the CPU side: the Linux build with the Deck's own game.so in
WSL on lavapipe drew it right. Not RADV's compression, robustness, FMA
splitting or ACO's optimizer either (RADV_DEBUG / ACO_DEBUG runs). A draw
list (new `SWRC_VKHLE_DRAWLOG=<frame>-<frame>`, which logs every draw's
pipeline, push constants and descriptor sets, and every image and view)
showed the head is one pipeline, colour (PRIM - SHADE) * TEX0 + SHADE, with
TEX0 a 32x32 linear R4G4_UNORM_PACK8 image (the N64's IA4, viewed RRRG)
that the emulator writes through mapped memory. RADV has no R4G4 at all; it
makes the image anyway and sampling it gives 1.0, so the head was the
primitive colour, white. The game asks for the format's features and makes
the image whatever the answer. vkhle now makes such an image R8_UNORM
(same bytes, same row pitch for the game) and points the game's views at a
twin R4G4B4A4_UNORM_PACK16 linear image (RRRRGGGG -> RRRRGGGG00000000),
refilled before each submission when the game's bytes changed
(SWRC_VKHLE_R4G4=1 forces it on a PC: pixel-identical there). Ruled out on
the way: the D24S8 depth buffer (RADV has no D24S8 either, but 32-bit float
depth changed nothing; kept behind SWRC_DEPTH32=1).
