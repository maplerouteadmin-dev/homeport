"""Boots each prepared game on two runtimes and puts the results side by side.

A shared runtime change (the Vulkan back end, NVN, the lifter) can break a
game other than the one it was made for. This runs every game headless on
the old and the new swrc for the same number of frames with the same
inputs, then reports exit code, frame rate and any fatal/crash/stall line
for each, and writes a sheet with the old and new frames in pairs.

Usage:
  python tools/compare_builds.py --old <old swrc.exe> --new <new swrc.exe>
      --games-root "<Homeport Games folder>" [--games "Name A" "Name B"]
      [--frames 2400] [--every 600] [--out <folder>]

A game is a folder with recomp/game.dll and romfs.bin (what Homeport
prepares). Saves go to a throwaway folder per run, never the game's own.
Frames differ where a movie or animation is caught at another moment, so
the sheet is for looking at, and the "diff" number only says where to look.
"""
import argparse
import glob
import os
import re
import subprocess
import sys

from PIL import Image, ImageChops, ImageDraw, ImageStat

ap = argparse.ArgumentParser()
ap.add_argument("--old", required=True)
ap.add_argument("--new", required=True)
ap.add_argument("--games-root", required=True)
ap.add_argument("--games", nargs="*")
ap.add_argument("--frames", type=int, default=2400)
ap.add_argument("--every", type=int, default=600)
ap.add_argument("--timeout", type=int, default=300)
ap.add_argument("--press", default="", help="SWRC_PRESS script for every game")
ap.add_argument("--out", default="compare_builds")
a = ap.parse_args()

games = a.games or sorted(
    os.path.basename(os.path.dirname(os.path.dirname(p)))
    for p in glob.glob(os.path.join(a.games_root, "*", "recomp", "game.dll")))
out = os.path.abspath(a.out)
os.makedirs(out, exist_ok=True)


def run(game, build, exe):
    g = os.path.join(a.games_root, game)
    d = os.path.join(out, re.sub(r"[^\w.-]+", "_", game) + "_" + build)
    os.makedirs(os.path.join(d, "save"), exist_ok=True)
    os.makedirs(os.path.join(d, "shots"), exist_ok=True)
    for f in glob.glob(os.path.join(d, "shots", "*.bmp")):
        os.remove(f)
    env = dict(os.environ, SWRC_SHOT_EVERY=str(a.every), SWRC_STALL_SECS="120",
               SWRC_SHADER_CACHE=os.path.join(g, "shader_cache"))
    if a.press:
        env["SWRC_PRESS"] = a.press
    cmd = [exe, "run", "--lenient", "--module", os.path.join(g, "recomp", "game.dll"),
           "--romfs", os.path.join(g, "romfs.bin"), "--saves", "save", "--headless", "--mute",
           "--exit-after-frames", str(a.frames), "--log", "run.log"]
    if os.path.isdir(os.path.join(g, "fonts")):
        cmd[cmd.index("--saves"):cmd.index("--saves")] = ["--shared-fonts", os.path.join(g, "fonts")]
    try:
        code = subprocess.run(cmd, cwd=d, env=env, timeout=a.timeout,
                              stdout=subprocess.DEVNULL, stderr=subprocess.DEVNULL).returncode
    except subprocess.TimeoutExpired:
        code = "timeout"
    log = open(os.path.join(d, "run.log"), encoding="utf-8", errors="replace").read() \
        if os.path.exists(os.path.join(d, "run.log")) else ""
    bad = re.search(r"(fatal[^\n]{0,100}|host crash[^\n]{0,100}|stall[^\n]{0,100})", log)
    fps = re.findall(r"frames \d+-\d+: ([\d.]+) fps", log)
    return d, code, fps[-1] if fps else "?", bad.group(1) if bad else ""


rows = []
for game in games:
    res = {b: run(game, b, exe) for b, exe in (("old", a.old), ("new", a.new))}
    for b, (d, code, fps, bad) in res.items():
        print(f"{game:40} {b}: exit {code}, {fps} fps {bad}", flush=True)
    rows.append((game, res["old"][0], res["new"][0]))

# Sheet: per game, one row per saved frame, old left and new right.
w, h, lab = 480, 270, 18
lines = []
for game, do, dn in rows:
    for f in sorted(glob.glob(os.path.join(do, "shots", "frame_*.bmp"))):
        fn = os.path.join(dn, "shots", os.path.basename(f))
        if not os.path.exists(fn):
            lines.append((game, os.path.basename(f), Image.open(f), None))
            continue
        lines.append((game, os.path.basename(f), Image.open(f), Image.open(fn)))
if lines:
    sheet = Image.new("RGB", (2 * w, len(lines) * (h + lab)), "black")
    dr = ImageDraw.Draw(sheet)
    for i, (game, name, im_o, im_n) in enumerate(lines):
        y = i * (h + lab)
        im_o = im_o.convert("RGB")
        diff = ""
        if im_n is not None:
            im_n = im_n.convert("RGB")
            if im_n.size == im_o.size:
                diff = f"diff {sum(ImageStat.Stat(ImageChops.difference(im_o, im_n)).mean) / 3:.1f}"
            sheet.paste(im_n.resize((w, h)), (w, y + lab))
        sheet.paste(im_o.resize((w, h)), (0, y + lab))
        dr.text((4, y + 3), f"{game}  {name}  old | new  {diff}", fill=(255, 255, 0))
    sheet.save(os.path.join(out, "sheet.png"))
    print("sheet:", os.path.join(out, "sheet.png"))
