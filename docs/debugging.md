# Debugging switches

`swrc run` (and some of `swrc build`/`recomp`) read `SWRC_*` environment
variables. They are how every problem so far was found. Most take `1`;
the ones with a value say so. Set them on the command line, e.g.
`$env:SWRC_SLOWFRAMES = "1"` in PowerShell, or `SWRC_SLOWFRAMES=1 swrc run …`.

Pair them with `--headless --mute --exit-after-frames N --log FILE` for
repeatable runs, and `--saves <copy>` so a test never touches a real save.

## Driving the game without a controller

| Switch | What it does |
|---|---|
| `SWRC_PRESS="A:600-6000/90;PLUS:300-301/1"` | Presses buttons by presented frame: `BUTTON:from-to/period` (each press lasts a few frames; directions also push the left stick, and RUP, RDOWN, RLEFT, RRIGHT push the right one). Names: A, B, X, Y, L, R, ZL, ZR, PLUS, MINUS, UP, DOWN, LEFT, RIGHT, … A `Pn.` prefix presses for player n (`P2.A:700-710/1`). |
| `SWRC_PRESS_CLOCK=1` | `SWRC_PRESS` and the live file count 1/30 s of real time since the first frame instead of frames: the same script presses at the same moments at 30 and 60 fps. A live line `TRACK <hex address>[:words] …` writes each frame's time and those words (as floats) to track.csv; `DELTASCAN` starts `SWRC_DELTA_SCAN` at the next frame. |
| `SWRC_FPS60=1` | A game's 60 fps setting on (as `swrc run --fps60`; Kirby and the Forgotten Land). |
| `SWRC_PLAYERS=<n>` | Players 1..n are connected with no device behind them (party play headless): the controller applet answers at once with them, and `SWRC_PRESS` drives them. |
| `SWRC_PRESS_LIVE=<file>` | The same, from a file re-read whenever it changes (frames relative to the read), for steering a running game; keeps `live.bmp` and `live_frame.txt` current. Lines `TRACE`, `DIFF`, `CALLTRACE <frames> <file>` arm those tools; `DUMP` writes the next frame's textures and render targets to `targets/`; `DRAWLOG` logs the next frame's draws (as `SWRC_DRAWLOG`); `THREADS` prints every guest thread's backtrace. A line `STEP <n>` holds the game after the next n frames (in its present, so game time stops too; `live.bmp` and `live_held.txt` show the held frame) until the file changes again: frame-by-frame play for fights. `SWRC_LIVE_EVERY=<n>` keeps `live.bmp` every n frames instead of every 15th. |
| `SWRC_PICK=<row>` | Choose a save (and Who's playing?) picks row N by itself after two seconds (0 = the first card). |
| `SWRC_USERS=<n>`, `SWRC_USER=<k>` | At least n profiles (missing ones are "Player N" with the ids earlier versions gave player N), and play as the k-th, without asking. In headless runs, profiles made this way aren't saved. |
| `SWRC_NOTICE=<text>` | Shows this message over the game once it has pictures (Homeport uses it to say which version plays). |
| `HOMEPORT_WORKED_AFTER=<seconds>` | Homeport, not `swrc`: how long a run has to be before the game counts as working with that version (ten minutes; `crates/swrc-gui/src/runtimes.rs`). |
| `SWRC_PROFILES=<file>` | Keep the profiles in this file instead of profiles.json beside Homeport's settings (tests). |
| `SWRC_EXIT_AFTER=N` | A clean exit after N presented frames (`--exit-after-frames` does the same). |
| `SWRC_SETTINGS=<file>` | Use this `input.toml` instead of the player's (benchmarks with fixed graphics settings). |
| `SWRC_RES=1440`, `SWRC_SCALE=1.5`, `SWRC_HANDHELD=1`, `SWRC_PROMPTS=xbox` | Override the resolution (or the bare factor on the game's sizes), console mode and prompt style for the run. |
| `SWRC_FXAA=0` or `SWRC_FXAA=1` | Override the saved FXAA anti-aliasing setting for the run. |
| `SWRC_LDN=1`, `SWRC_LDN_IP=a.b.c.d`, `SWRC_LDN_PEERS=a.b.c.d[:port],…`, `SWRC_LDN_PORT=n` | Local wireless play on; this machine's address (and what its sockets bind to); addresses a scan also asks by unicast; the discovery port (11452). Two copies on one PC: `SWRC_LDN_IP=127.0.0.1` for one, `SWRC_LDN_IP=127.0.0.2 SWRC_LDN_PEERS=127.0.0.1` for the other, separate `--saves`. Log lines start `ldn:` and `vsock:`. |
| `SWRC_TIMEZONE=Asia/Tokyo` | The time zone games see instead of the host's (an IANA name, or a POSIX TZ string such as `EST5EDT,M3.2.0,M11.1.0`). Rules come from the firmware's time zone data (`swrc fonts`), else the host; the log's `time: time zone` line says which. |

## Seeing what happened

| Switch | What it does |
|---|---|
| `SWRC_SHOT_EVERY=N` (+ `SWRC_SHOT_FROM=M`, `SWRC_SHOT_MAX=K`) | Saves every Nth presented frame as `shots/frame_<n>.bmp` from frame M (at most K, default 400). The fastest way to see a headless run. Homeport's short messages to the player are drawn on them; its menus are not. |
| `SWRC_FRAMETIMES=1` | Prints, every 300 frames, how evenly frames reached the screen (p5, median, p95, max) and the pacing figures. |
| `SWRC_VSYNC_FLUSH=1` | Windowed runs on Windows: count refreshes by DwmFlush's returns, as before 5 December (the clock now counts them by time, from the compositor's refresh period and phase). With `SWRC_FRAMETIMES=1` the clock's own ticks are summarised every 1,800 (`[vsync]` lines). |
| `SWRC_SLOWFRAMES=1` | Names the cause of every frame over 45 ms: what the runtime spent (draw recording, GPU waits, pipelines made, texture views…) versus the game's own work; `[spans]` totals per 120 frames. |
| `SWRC_TITLE_STATS=1` | The performance figures in the window title (the same as F1 > Performance > Stats). |
| `SWRC_SAVELOG=1`, `SWRC_SLOW_SAVE_MS=n` | Logs when save data is first written to and committed, how long putting it on the drive took (`[save] on the drive`), and when the game holds its exit back; makes each change to save data take n ms longer (closing during a save). |
| `SWRC_SIZELOG=1` | Logs the window's size and the picture's whenever they change (full-screen problems). |
| `SWRC_DRAWLOG=N` | Every draw of presented frame N+1: pipeline, shaders, render targets, textures. |
| `SWRC_DRAWLOG_SPAN=K` | With `SWRC_DRAWLOG=N`: log K frames from N (a scene still loading at N has few draws). Each texture line gives its handle and sampler (min, mag, wrap s, wrap t, lod min, lod max, bias, compare bits); `[ubupdate]` lines are the uniform buffer updates between the draws. |
| `SWRC_VIEWLOG=1` | Each distinct texture view registered in a texture pool (levels, layers, format, target against the texture's own) and every sampler registered, with the builder's words. |
| `SWRC_SAMPLERLOG=1` | Each sampler id the first time a title registers it, with the running count and the pool's size: a title whose ids keep climbing is not sharing its samplers (Super Mario Odyssey registered all 3,840 within one load while `nvnSamplerCompare` was missing; 169 with it). |
| `SWRC_DRAWLOG_SIZE=WxH` (+ `SWRC_DRAWLOG_FROM=N`) | The same for every draw into targets of that size, in any frame (from presented frame N), with each fragment uniform buffer's first 0x400 bytes (finding a pass that runs once, such as a colour table built at a scene load). It slows the frames it logs: a problem that hangs on timing may come or go with it. |
| `SWRC_DRAWLOG_KEY=<key part>,…` | Every draw whose shader keys contain one of these, in any frame, with its textures and samplers but no uniform buffers: cheap enough to leave timing alone. |
| `SWRC_SCHEDLOG=1` | With emulated cores: how long threads waited for their core, per priority and core, every five seconds (a sound thread that waits over 5 ms is heard); each core taken from a thread that didn't answer. `[audren] gaps` lines count late audio frames. |
| `SWRC_KEEP_SHADER_CODE=1`, `SWRC_XLATE_GLSL=1` | Keep each translated shader's Maxwell code (and its control section, `<key>.ctl`), and write it as GLSL too (`<key>.glsl` in the shader cache): reading what a shader does. Translations only happen for shaders not in the cache: point `SWRC_SHADER_CACHE` at an empty folder. |
| `SWRC_OPLOG=N` | Every executed NVN command from frame N on (big). `SWRC_OPPROF=1`: time per command kind (the top 8; `SWRC_OPPROF_TOP=N` for more; calls into other command buffers are not counted on their own, their commands are). |
| `SWRC_WRITESLOG=1` | With `SWRC_OPPROF`: which threads write guest memory through the kernel's API (count, bytes) per 120 frames. The `[perf] draw phases` line also counts guest-buffer copies reused and made. |
| `SWRC_IDLE_WAIT=1` | The GPU queue thread, out of work, waits until the GPU is idle before it takes the next job (as before December 17). |
| `SWRC_QUEUE_SUBMITS=1` | Linux: the GPU queue thread hands each submission to the driver itself, as before 17 December (the recording thread does it now). |
| `SWRC_GPU_LOST_AT=N`, `=N:panic` | The GPU queue thread finds the GPU lost (or fails otherwise) at frame N: the game must end with one `error: ` line and exit code 101. |
| `SWRC_PRESENT_FAIL_EVERY=N` | Every Nth frame's Vulkan presentation fails, to see it set up again. |
| `SWRC_PRESENT=gdi` (or `x11`) | The window is drawn the old way (GDI on Windows, X11 on Linux), not through a Vulkan swapchain. |
| `SWRC_PRESENT_LOSE_AT=N` | Vulkan presentation is lost for good at the Nth picture shown: Windows then opens a new window drawn with GDI. |
| `SWRC_PRESENT_MODE=fifo` | The swapchain uses FIFO, as on a GPU without MAILBOX. |
| `SWRC_PRESENT_AB=seconds` | Windows, measuring: Vulkan and GDI in turns of that length (a new window each turn), so the two can be compared within one run; `[window] A/B:` lines mark the turns. |
| `SWRC_WINDOW_SIZE=WxH` | Windows, measuring: a borderless window of that size at the main screen's corner, whatever the screen's size. |
| `SWRC_FULLSCREEN_AFTER=s[,s...]` | Switches full screen by itself that many seconds after the window opened, as F11 does. |
| `SWRC_REWRITTEN=N` | Room for N old command list handles (262,144); with `SWRC_CMDSTATS=1` it says how many are kept and forgotten. |
| `SWRC_NO_GEOMETRY_CACHE=1` | Linux, where guest memory is copied: copy vertex and index data again in every submission instead of keeping copies while the kernel says their pages are unwritten. |
| `SWRC_WHOLE_UNIFORMS=1` | Where guest memory is copied to the GPU, copy uniform buffers as far as they are bound, not only as far as the shader can read. |
| `SWRC_NO_POOL_EXPORT=1` | AMD on Linux: import the pools the GPU writes (titles with `set_import_written`), as before, rather than move them into GPU memory mapped at the same addresses. |
| `SWRC_PROGLOG=1`, `SWRC_RTLOG=1`, `SWRC_POOLLOG=1`, `SWRC_IMPORTLOG=1`, `SWRC_COPYLOG=1`, `SWRC_SYNCLOG=1`, `SWRC_MEMLOG=1`, `SWRC_AUDIOLOG=1`, `SWRC_TEXLOG=1` | One-line logs of, respectively: shader programs bound, render targets made, memory pools, guest memory imports into Vulkan, texture copies, NVN sync objects, memory mappings, audio buffers, texture views made for sampling (format, size, swizzle) and bindings that got a dummy texture. |
| `SWRC_VRAM_MB=N` | Graphics memory: as if the driver's limit were N MB. Textures unused for long are let go from 85% of it on (`[vk] graphics memory ...` lines; `SWRC_NO_MAKE_ROOM=1`: never). `SWRC_MEMLOG=1` shows how many MB of textures are in use and unused. |
| `SWRC_ROOM_TEST_MB=N` | As if this were a Steam Deck whose kernel gives graphics memory N MB (vk/room.rs): makes room from 70%, asks for no more above 80%, ends the game at 92%. `SWRC_NO_ROOM=1`: the real limit on a Deck is not kept (it can lock the Deck up). |
| `SWRC_DUMP_TARGETS=N`, `SWRC_DUMP_TEXTURES=N` | Write frame N's render targets, or the textures sampled for frame N+1, to `targets/` as images. `SWRC_DUMP_MIPS=1` writes every mip level, and every layer or cube face, of each texture too (`_lL_mipK` files); `SWRC_DUMP_RAW=1` also writes the texels of targets up to 512x512 as they are (`.raw`: float data a picture clips). The DDS files have a 148-byte header (DX10). |
| `SWRC_DUMP_AFTER=<shader key part>[,...]` | In a live DRAWLOG frame, every render target written to `targets_after/<n>/` right after each draw that uses one of those shaders, with the draw's targets in the log (`[dump-after]`): which draw changes a picture. Reads back mid-frame (slow). |
| `SWRC_DUMP_ONLY=<hex addr>[,...]` or `=bound` | Dumps (live DUMP, `SWRC_DUMP_AFTER`) write only these targets, or only the draw's own targets: `SWRC_DUMP_AFTER` otherwise writes every target after every draw (12 GB for 58 draws in Mystery Dungeon). |
| `SWRC_DRAWLOG_GEOM=1` | Each logged draw's first vertex stream and guest indices written to `geom/` (`<n>_vb_<addr>_s<stride>.bin`, `<n>_ib_<addr>_w<bytes>_n<count>.bin`): checking the geometry the title built. |
| `SWRC_NO_MASKED_CLEAR=1` | Colour clears with a channel mask clear every channel, as before masked clears were drawn (comparing; vk/masked_clear.rs). |
| `SWRC_SAMPLE=1` | Also logs every surface created or redefined (`[vk] surface …`). `SWRC_PARKED=N` keeps N rendered targets parked instead of 64; `SWRC_RELOAD_ALL=1` re-uploads every CPU texture each submission (a stale upload suspected). |
| `--trace`, `--trace-svc`, `--trace-gpu` (flags, not variables) | Every IPC request, system call, or GPU command with its result. |
| `SWRC_IPC_DUMP=<service>`, `SWRC_IPC_BT=<text>` | Hex-dump IPC messages of a service; print a guest backtrace at IPC traces containing the text. |
| `SWRC_REPORT_AFTER=<seconds>` | Marks a problem by itself that long after the window opens, as Game > Report a problem here does (`problem_reports/<time>/`: picture, figures, a copy of the save). Needs a window (not `--headless`). |
| `SWRC_NVNCALLS=1` | Every NVN call by name with its first four arguments (big): which call a title's start-up trips on. Pair with `SWRC_WATCH`/`SWRC_WATCH_AT` (needs `--trace`) to find which call wrote a guest address. |
| `SWRC_MOVIE_AVC=0` | Leave H.264 movies to the SDK's own decoder (no pictures) instead of the system's (Media Foundation on Windows, libavcodec on Linux). |
| `SWRC_MOVIE_TRACE=1` | Every call of nn::movie's decoder (ours), with its arguments, result and the caller's address; the media data the title configures it with (key by key); each output handed out (index, time, flags) and each end-of-stream input. |
| `SWRC_DISPATCHLOG=1` | Every compute dispatch: shader key, group counts and, per bound guest buffer, its address, size and how many bytes are non-zero (is a compute pass reading anything?). |
| `SWRC_STACKS_AT=N` | Once frame N is shown, every guest thread's stack (as the stall dump prints them): where a title's threads are parked while the picture still updates, such as a cutscene that never ends. |
| `SWRC_OBSERVE=name,...` | For functions recompiled as `hle_try` (config `hle_try = [...]`): each call's arguments and result, the original running (finding why a library gives up). |
| `SWRC_ROMFS_READLOG=<file>` | Every RomFS read as an `offset length` line (which parts of a big image a run needs, to copy only those to another machine). |
| `SWRC_LISTS=N` | Recorded command lists are swept from N on (default 60,000): `unknown command handle` in the log means a sweep lost one still in use. |
| `SWRC_SOUND_DUMP=<file>` | What the speakers get, as raw 48 kHz stereo 16-bit samples: every output's played sound added together in time, silence where an output ran short (is there sound, gaps, clipping?). The last second is left out. Before 0.4.1 it was the appended buffers one after another, which with two outputs at once (Bayonetta 2's menus) alternated and showed gaps nobody heard. |
| `SWRC_SOUND_DUMP_EACH=<prefix>` | Per output n: `<prefix>.n.in.raw` (what the title appended: gaps there are the title's own) and `<prefix>.n.out.raw` (what was played, silence where the queue ran short). |
| `SWRC_TEST_SLEEP=<after s>:<slept s>` | As if the machine had slept: the game's date moves on, its tick doesn't. |
| `SWRC_AUDIOGAPS=1` | Every audout opened (`output n`) and, every 10 s with any, how often each output ran short (`audio: output n ran short`). |
| `SWRC_AUDIOLOG=1` | audout commands, appended and released buffers, and the output threads' queues. |
| `SWRC_WATCH_AT=<text>` + `SWRC_WATCH=<addr>` | Log a guest address's value at IPC traces containing the text. |
| `SWRC_PROGRESS=1` | Machine-readable `@progress` lines (Homeport sets it). |

## Where the time goes

| Switch | What it does |
|---|---|
| `SWRC_PROFILE=1` | Samples the guest threads every few ms and writes which recompiled functions were running (`swrc_symbols.txt` beside the module names them). `SWRC_PROFILE_PHASE=k` also counts the samples during frames with n % 30 == k (periodic spikes). `SWRC_SAMPLE=<secs>` prints the samples live. |
| `SWRC_SAMPLER=<from>-<to>` (+ `SWRC_SAMPLER_GUEST=1`, `SWRC_SAMPLER_FOCUS=a,b`, `SWRC_SAMPLER_SYMS=<pdb folder>`) | Windows: samples the GPU queue thread (or, with `SWRC_SAMPLER_GUEST`, the title's main thread) about every half millisecond between those presented frames and prints the hottest functions with their source lines as `[prof]` lines; FOCUS also lists the callers of functions whose names contain those words (`memlog,lock_slow` finds allocations and lock waits). |
| `SWRC_GUEST_PROFILE=1` | The recompiled module counts calls per guest function and writes the profile at exit. |
| `SWRC_HLECOUNT=1`, `SWRC_LOCKPROF=1` | Calls per host (HLE) function; time spent in each while the kernel lock is held. |
| `SWRC_WAITLOG=1`, `SWRC_THREADLOG=1` | Per wait site: count and time blocked; how long started threads take. |
| `SWRC_FNGAPS=1`, `SWRC_FPCR_LOG=1` | Largest gaps between recompiled functions (host code the profiler can't name); every distinct FPCR value threads run with. |
| `SWRC_UNPACED=1` | Run as fast as possible (no 30 fps pacing): the headroom figure. |
| `SWRC_UNPACED_FROM=<frame>` | At the game's pace until that frame, then as fast as possible (a script that reaches its scene by waiting).  SWRC_FRAMETIMES keeps counting after it. |
| `SWRC_AB=<from>:<frames>` | Measures a change inside one run (the PC's load moves fps between runs): from that presented frame on, changes that ask `envs::ab()` are on for `<frames>` frames, off for as many, in turns. Now: recorded commands' data kept inline and copied without zeroing first, and op lists reused. |
| `SWRC_FAST_UNTIL=<frame>` | Run unpaced until that frame, then at the game's pace: scripted runs through a long intro (Project Dodo's NX_FAST_UNTIL). Frame numbers in SWRC_PRESS stay the same. |
| `SWRC_NODRAW=1`, `SWRC_NOTEXELS=1`, `SWRC_NOCOMPUTE=1`, `SWRC_NODEPTH=1`, `SWRC_NOCULL=1`, `SWRC_SKIP=key,key` | Leave out draws, texel uploads, compute, the depth test, culling, or the draws using these shader keys: bisecting a rendering problem or a cost. |
| `SWRC_GPU=cpu` | The software rasteriser instead of Vulkan (homebrew tests). |

## Finding things in the game's memory

| Switch | What it does |
|---|---|
| `SWRC_PEEK=addr,addr` (+ `SWRC_PEEK_FRAME=N`) | Log the u64s at those guest addresses on frame N. |
| `SWRC_POKE="addr=value,…"` (+ `SWRC_POKE_FROM=N`) | Write values into guest memory from frame N on (what-if tests: "is this the frame step?"). |
| `SWRC_SCAN="what@frame"`, `SWRC_SCAN_KEEP` | Scan writable memory for a value at a frame; keep the candidates that hold it. |
| `SWRC_DELTA_SCAN=N` (+ `SWRC_DELTA_MOVE=1`) | Snapshot at frame N, then list words that advance by a constant each frame: clocks (seconds) or, with DELTA_MOVE, positions moving at a steady speed. |
| `SWRC_WATCH=addr[,len]` + `SWRC_WATCH_FRAME=N` (+ `SWRC_WATCH_READS=1`) | A data watchpoint from frame N: every writer (or reader) is logged with a guest backtrace (Windows). Both numbers are hex; `addr` may be `hid+off`, an offset into the hid shared memory (its address differs per run; `SWRC_HIDLOG=1` prints it). `SWRC_WATCH_GUEST=1` ignores the runtime's own accesses; `SWRC_WATCH_MAX=N` logs more than the first 64. |
| `SWRC_WATCH_START=addr[,len]` | The write watchpoint armed when the crash handler is installed (Windows), before the program's first instruction. It did not catch static constructors' writes to module data in Dragon Ball FighterZ (the module is copied in after): use it for heap addresses. |
| `SWRC_CRASH_TLS=<slot>` | At a host crash: every thread's TLS block, its nn::os ThreadType and its values in nn::os TLS slots slot..slot+7 (do two threads share a per-thread object?). |
| `SWRC_CRASH_FIND=value,start,len` (hex) | At a host crash: where a u64 value sits in a guest range (up to 64 places): find what a garbage pointer was copied from, then watch it. |
| `SWRC_WATCH_MAPPED=addr[,len]` | The same write watchpoint, armed as soon as svcMapPhysicalMemory first maps the address (start-up, before any frame: heap metadata a title corrupts early). Raise `SWRC_WATCH_MAX` for busy words. |
| `SWRC_POLL=addr` | A host thread polls the guest u64 there (from when its page is first mapped) and logs every change; with `SWRC_CALLTRACE` the changes are marked in the trace (`fffe addr old new`), and with `SWRC_NVNCALLS` an NVN call that changed it is named. Catches what the page-protection watchpoint misses. |
| `SWRC_DIFF_START=1` | With `SWRC_DIFF`: differential testing from the start instead of from a `DIFF` line (start-up crashes). |
| `SWRC_PHYSLOG=1` | Every svcMapPhysicalMemory (address and size) and svcUnmapPhysicalMemory. |
| `SWRC_ALIAS_SIZE=<hex>`, `SWRC_TOTAL_MEMORY=<hex>` | Override the VAMM alias region's size and the process's memory limit (quirks.rs per-game values). |
| `SWRC_POLL_STOP=1` | With `SWRC_POLL`: on each change, suspends every guest thread and prints where each is (host function, guest backtrace, registers). The writer has usually moved on a little, but its call stack names it. |
| `SWRC_CALLTRACE=<spec>` | Trace calls between recompiled functions for some frames into a file (`tools/calltrace_diff.py` compares two). |
| `SWRC_MATHTEST=<spec>` | Run a math self-test at start (FP conformance). |

## Correctness checks

| Switch | What it does |
|---|---|
| `SWRC_DIFF=<dir>` (+ `SWRC_DIFF_FRAMES`, `SWRC_DIFF_TIMES`, `SWRC_DIFF_LOG`) | Differential testing: run guest functions both natively and in the interpreter and compare (a recompiler bug shows as a mismatch; `tools/diff_exec.py`). |
| `SWRC_SYNC_GPU=1`, `SWRC_SYNC_SHADERS=1`, `SWRC_SYNC_PIPELINES=1` | Do each submission, shader translation or pipeline build synchronously (removes races from a comparison; slower). |
| `SWRC_NO_WARM=1`, `SWRC_NO_PIPELINE_CACHE=1` | Start with cold caches (first-run behaviour). |
| `SWRC_FLIP_Y=1`, `SWRC_FLIPFRONT=1` | Flip the frame or the front-face winding (upside-down or inside-out rendering). |
| `SWRC_SCALE_ALL=1` | Render every render target at the resolution scale, as before only screen-like ones were (simulation grids, shadow maps and blur pyramids stay at the game's size now). |
| `SWRC_NO_INVARIANT=1` | Leave vertex shaders' Position output without the Invariant decoration (as before it was added: tells whether geometry missing from a depth-EQUAL colour pass is an invariance problem). |
| `SWRC_NO_DEFAULT_OUTPUTS=1` | Leave vertex shaders as translated: outputs a fragment shader reads and the vertex shader never writes stay undefined instead of (0, 0, 0, 1). With `SWRC_SHADERLOG=1` the pairs that get them are listed. |
| `SWRC_VOTE_KEYS=1` | Programs with a VOTE instruction (ballots) get the newer keys in any game, so their cached translations are made again with the current translator (on by itself for Legends Z-A). |
| `SWRC_STORAGE_IMAGES=1`, `SWRC_NO_STORAGE_IMAGES=1` | Bind images (nvnCommandBufferBindImage(s)) to the shaders that store to them or do atomics on them, colour images being made with storage usage where their format allows (on for Scarlet/Violet), or not (such draws skipped, as before). `SWRC_BINDLOG=1` logs the image binds (and uniform buffer binds). |
| `SWRC_STENCIL_VIEWS=1`, `SWRC_NO_STENCIL_VIEWS=1` | Sample a depth/stencil texture whose view asks for its stencil through a stencil view (on for Scarlet/Violet), or not (the depth, as before). |
| `SWRC_GPU_INDIRECT=1`, `SWRC_NO_GPU_INDIRECT=1` | Indirect draws take their instance count on the GPU, after the compute shader that counts what is in view (on for Echoes of Wisdom, whose trees flickered and had no leaves), or from guest memory when the draw is recorded. `SWRC_INDIRECTLOG=1` prints the counts read there, and once a frame how many of the last frame's had changed since (were read too early). |
| `SWRC_SKIPLOG=1` | Every draw and dispatch left out, with the frame and the reason (a shader or pipeline not ready, transform feedback). |
| `SWRC_BATCHES=1` | When each instanced draw (indices x instances) comes into the picture and when it goes: tells in which frame plants or rocks appear without looking at pictures. |
| `SWRC_DRAW_BT=<indices>x<instances>[x<how many>]` | The guest call stack and registers the first times (default 4) the title records that instanced draw; `<count>x0` catches a plain DrawArrays of that many vertices. |
| `SWRC_SLOW_SHADERS=ms[:from-to[:key]]`, `SWRC_DELAY_READS=ms[:MB/s]` | Delays each shader translation (in those frames, of keys holding that text) or each file read of 64 KB and more, to make loading races frequent. Limiting the process to two CPU cores does more. |
| `SWRC_GPU_INDIRECT_ALL=1` | The same also for draws that start at a later index or instance, which the switch above leaves alone (all of Scarlet's and Violet's; off in every game). |
| `SWRC_LOSE_DISPATCHES=<key>:<n>` | Leave out the first n dispatches of a compute program, to see what they are for. |
| `SWRC_ANISOTROPY=<1-16>`, `SWRC_NO_PLAIN_FLAT=1` | The forced anisotropic filtering for this run (headless runs don't read the settings file and use 4x; a PC window defaults to 16x), and the per-game quirk that keeps it off single-level textures turned off. |
| `SWRC_SELF_READS=1`, `SWRC_NO_SELF_READS=1` | Draws that sample the colour target they render into see what was there before the draw (on for Kirby), or read it as it is (undefined). Done in feedback loops where the GPU has them; `SWRC_NO_FEEDBACK_LOOP=1`: with a copy of the target before each such draw. A `[perf]` line counts both. |
| `SWRC_DEPTH32=1` | Use 32-bit depth as AMD GPUs do (reproduce Steam Deck rendering on NVIDIA). |
| `SWRC_NO_WRITE_WATCH=1`, `SWRC_NO_MIRROR=1`, `SWRC_WRITE_TRACKING=1`, `SWRC_FP_FULL=<bytes>` | Behave as Linux does (no page write tracking); read geometry in place; opt into Linux userfaultfd tracking; compare textures whole up to this size. |
| `SWRC_GPU_THREADS=1` | One GPU thread: render passes recorded on the queue thread too (the second thread is vk/record.rs). |
| `SWRC_NO_TEXTURE_WATCH=1` | Linux: hash CPU textures at every check, without first asking the kernel whether their pages were written (`TexWatch`). |
| `SWRC_LEGACY_HANDLES=1`, `SWRC_LEGACY_WAKE=1`, `SWRC_NO_FAST_HLE=1`, `SWRC_LOCKED_RECORDING=1`, `SWRC_NO_PUSH=1`, `SWRC_NO_MAINTENANCE5=1`, `SWRC_NO_IMAGE_HEAP=1`, `SWRC_NO_VSYNC=1`, `SWRC_ONE_CORE=1`, `SWRC_CORES=1` (`SWRC_NO_CORES=1`: off for a game that turns it on), `SWRC_NO_CORE_HOLD=1` (a thread whose emulated core was taken runs on), `SWRC_NO_LOOK_FIRST=1` (blocked threads take their emulated core at every look), `SWRC_NO_EVENT_WAKE=1` (waits see host signals within 10 ms, not at once), `SWRC_NO_SAVE_SYNC=1` (commits don't fsync), `SWRC_NO_AUDIO_FOLLOW=1` (Windows: sound stays on its first device), `SWRC_YIELD_US=<us>`, `SWRC_HANDHELD_ONLY=1`, `SWRC_NO_PAD=1` | Switch an optimisation or a behaviour back to its earlier form, to tell whether it caused a regression. |
| `SWRC_SMO_ASYNC=1`, `SWRC_SMO_HEAP_LOCK=0`, `SWRC_SMO_LATE_SAMPLERS=1`, `SWRC_SMO_FOG_READ=1`, `SWRC_LA_JOBS=0`, `SWRC_SV_PLANTS=0` | Per-game fixes off, to see the problem come back: Super Mario Odyssey's draws no longer wait for their shaders and pipelines (a scene whose colour table was skipped stays black), its sead heaps keep their own locking choice (and `SWRC_SMO_FOG_READ=0` turns off its fog read-back, `SWRC_SMO_FOG_READ=wait` reads the fog's textures as they are now, waiting for the GPU, as the first version did; `SWRC_SMO_FOG_LOG=1` logs each of the game's reads of the fog's textures, `SWRC_SMO_FOG_STATS=1` what the read-back costs the game thread and how old its copies are); `SWRC_SMO_OCCLUSION=0` draws every object under a render condition, as before, instead of skipping those whose last two occlusion tests passed no samples (the `[perf] occlusion` line counts the conditions, the skips, and the skips the same frame's test showed visible), and with `SWRC_SMO_LATE_SAMPLERS=1` its sampler settings are read when a draw runs, not when its texture is bound (the ground fog covers the hills after a scene restart, two times in three); Link's Awakening's frame-job hooks. |

## Tuning

| Switch | What it does |
|---|---|
| `SWRC_CHUNK=N`, `SWRC_CHUNK_LATER=M` | Submit every N draws (default 300; 0 off); after a frame's first piece, every M (default N; 1000 on Linux when SWRC_CHUNK is unset). `SWRC_CHUNK=300` gives the old pieces on Linux too. |
| `SWRC_FRAMES_AHEAD=N` | Frames the GPU may run ahead (default 2). |
| `SWRC_IMPORT_CHUNK_MB=N`, `SWRC_PREIMPORT=1`, `SWRC_PREIMPORT_MS` | Size of guest-memory chunks imported into Vulkan; import in the background. |
| `SWRC_GPU_COUNTERS=1`, `SWRC_NO_GPU_COUNTERS=1` | What nvnCommandBufferReportCounter reports is measured by the GPU (its busy time, samples passed), or is the queue thread's clock and "visible" (the default, except where quirks.rs turns it on). `SWRC_COUNTERLOG=1` logs each report of the GPU's as it is written to the game's memory. |
| `SWRC_CAPTURE_RUNS=1`, `SWRC_NO_CAPTURE_RUNS=1`, `SWRC_CAPTURELOG=1` | Transform feedback captures in a row share one barrier (on for Legends: Arceus), in any title; or a barrier after every capture; or a line for each run of captures that shared one, with the command that ended it. |
| `SWRC_PRESENT_INTERVAL=N`, `SWRC_FORCE_INTERVAL=N` | Present every N vblanks, or tell the game its interval is N (1 = the game runs at double speed: it steps per frame). |
| `SWRC_SHADER_CACHE=<dir>`, `SWRC_XLATE=<path>` | Where shaders and pipelines are kept; where the shader translator is. |
| `SWRC_KB_PREVIEW=<file>`, `SWRC_KB_FONTS=<dir>`, `SWRC_PROMPT_PREVIEW=<dir>` | Render the software keyboard or the button prompts to files (checking their look). |

## Recompiling and building

| Switch | What it does |
|---|---|
| `SWRC_CC=<compiler>`, `CC` | Which C compiler builds the module (clang-cl/clang preferred when found; `SWRC_CC=cl` for MSVC). |
| `SWRC_CFLAGS="…"` | Extra compiler flags (part of the rebuild stamp). |
| `SWRC_BUILD_JOBS=N` | Parallel compiles (default: all cores). |
| `SWRC_COMPILE_SLOW_SECS=N` | A file still compiling after N seconds (default 300) is rebuilt with lighter optimisation. |
| `SWRC_RECOMP_LOCALS=1` | Guest registers in C locals at recompile time (tried on Shield: no gain, 2.2x larger). |
| `SWRC_FUZZ_MEM=1` | For `tools/fuzz_lift.py` / `liftfuzz`: include memory in fuzz comparisons. |
