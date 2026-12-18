# Regression check

Plays prepared games headless, with scripted buttons on copies of saves, and
compares what they show with runs a person has approved. Use it before
trusting a change to the shared runtime. Needs Python 3.11 or newer and Pillow.

## Setting up

1. Copy `local.example.toml` to `local.toml` (git ignores it) and fill in this
   machine's folders. Put *copies* of saves in `saves_root`, named as in
   `games.toml`.
2. `python regress.py learn core -n 3` plays each core game three times.
3. Open each `candidates.html` it names. Only when the pictures are right:
   `python regress.py accept shield` (it asks you to type the game's name).

Known good pictures are game imagery: they stay in the work folder and are
never committed.

## Every day

```
python regress.py --swrc <new swrc> run core      before merging a shared change
python regress.py run rotate                      the next 3 of the other games
python regress.py run all
python regress.py run smash tennis --settings player
bash nightly.sh 07:00                             core + rotate, at both settings
```

Each run writes one page, `<work>/runs/<time>/report.html`; `<work>/latest.html`
and `latest-player.html` lead to the newest. The exit code is 0 (all passed),
1 (a failure), 2 (something to look at), 3 (some game was not run) or 4 (the drive it
writes to is nearly full: it stopped, since short files look like a game's fault).

| Result | Meaning |
|---|---|
| pass | the pictures, frame rate, exit code and log are as before |
| look | part of a picture, the log or the speed differs: open the page |
| fail | a crash, hang or early stop, 30% or more of a picture off, or under 65% of the frame rate |
| not run | the PC was busy or a file was missing: says nothing about the game |

When a change was meant to alter the picture, look at the page and then
`python regress.py accept <game> --from-run <that run's folder>` (add `--add`
to keep the older pictures too), or learn again.

## How pictures are compared

The same script never gives the same pixels twice. Around each checkpoint every
20th frame is kept, seven in all, at 640x360. A picture is cut into 16x9 tiles; each tile
is described by its colour, contrast, fine detail and a 4x4 pattern of light
and dark. A new picture is held against every approved one near that
checkpoint, and the closest counts. How much a tile may differ is learned from
how much the approved runs differ among themselves. The checkpoint's result is
the middle one of its pictures.

So it notices faults that last and cover at least a few tiles. It does not
notice: a flicker in single frames, a fault smaller than about 3% of the
picture, anything wrong in the approved pictures themselves, sound,
or any place the scripts don't visit. In scenes marked "busy" only coarse
faults show. `python measure.py` measures both kinds of mistake on the known
good runs at hand; run it after changing `compare.py` or a script.

Runs are kept comparable: the game's clock, random seed, graphics settings and
profile are fixed, the LAN is off, the shader cache starts empty. Nothing
starts while too little memory is free, the quiet file exists, a listed program
runs or somebody plays. Frame rates are not judged when other programs use a
quarter of the CPU or more.

## Adding a game

Add it to `games.toml`. Choose checkpoints where the game waits for the player
(a menu, a pause, standing still), not cuts, fades or typed-out text, and at
least one in a 3D scene. `core` holds the games that between them use most of
the runtime's special handling (see the notes there and `quirks.rs`).
