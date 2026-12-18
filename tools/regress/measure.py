"""How often the check cries wolf, and what it notices.

  python measure.py [<game> ...]
  python measure.py --judge <a report's folder> [<game> ...]

Uses the known good runs, or where a game has none yet, its candidates (and
says so: nobody has approved those, so the figures describe the comparison,
not the games). With --judge, says how that run's pictures compare. Each run in turn is taken out and
judged against the rest, as it is (a verdict other than pass is a false
alarm) and then with its pictures damaged in ways renderers break (anything
but pass is a catch). Runs with a debugging switch that breaks the renderer
(`regress.py run <game> --env SWRC_NODEPTH=1`) are the more honest test of
the second; this one covers every game cheaply.
"""
import glob
import os
import random
import sys

from PIL import Image, ImageDraw, ImageFilter

import compare
import regress
import runner


def region(im, share, detailed):
    """A box of that share of the picture: where the most (or average) detail is."""
    w, h = int(640 * (share * 1.6) ** 0.5), int(360 * (share / 1.6) ** 0.5)
    e = im.convert("L").filter(ImageFilter.FIND_EDGES).crop((2, 2, 638, 358))
    spots = []
    for y in range(0, 356 - h, 24):
        for x in range(0, 636 - w, 32):
            v = e.crop((x, y, x + w, y + h)).resize((1, 1), Image.Resampling.BOX).getpixel((0, 0))
            spots.append((v, x, y))
    spots.sort()
    _, x, y = spots[-1] if detailed else spots[len(spots) // 2]
    return x, y, x + w, y + h


def gone(im, box):
    """The box's content replaced by a smooth fill from its left and right edges."""
    x0, y0, x1, y1 = box
    edge = Image.new("RGB", (2, y1 - y0))
    edge.paste(im.crop((x0, y0, x0 + 1, y1)), (0, 0))
    edge.paste(im.crop((x1 - 1, y0, x1, y1)), (1, 0))
    out = im.copy()
    out.paste(edge.resize((x1 - x0, y1 - y0), Image.Resampling.BILINEAR).filter(ImageFilter.BoxBlur(6)), (x0, y0))
    return out


def scramble(im, box):
    x0, y0, x1, y1 = box
    s = 12
    cells = [(x, y) for y in range(y0, y1 - s, s) for x in range(x0, x1 - s, s)]
    other = cells[:]
    random.Random(1).shuffle(other)
    out = im.copy()
    for a, b in zip(cells, other):
        out.paste(im.crop((b[0], b[1], b[0] + s, b[1] + s)), a)
    return out


def stripes(im):
    mask = Image.new("L", im.size)
    d = ImageDraw.Draw(mask)
    for x in range(-360, 640, 10):
        d.line([(x, 360), (x + 360, 0)], fill=90, width=4)
    return Image.composite(Image.new("RGB", im.size), im, mask)


def tint(im):
    r, g, b = im.split()
    return Image.merge("RGB", (r.point(lambda v: v * 0.75), g, b.point(lambda v: min(255, v * 1.2))))


DAMAGE = {  # name: f(picture, box of the first picture of the run)
    "all black": (0, lambda im, b: Image.new("RGB", im.size)),
    "upside down": (0, lambda im, b: im.transpose(Image.Transpose.FLIP_TOP_BOTTOM)),
    "half the light": (0, lambda im, b: im.point(lambda v: v * 0.5)),
    "a fifth darker": (0, lambda im, b: im.point(lambda v: v * 0.8)),
    "washed out": (0, lambda im, b: im.point(lambda v: 255 * (v / 255) ** 0.6)),
    "wrong colours": (0, lambda im, b: tint(im)),
    "dark stripes over it": (0, lambda im, b: stripes(im)),
    "textures without detail": (0, lambda im, b: im.filter(ImageFilter.BoxBlur(5))),
    "a fifth missing": (0.20, gone),
    "a tenth missing": (0.10, gone),
    "text or detail gone (6%)": (-0.06, gone),
    "text or detail gone (3%)": (-0.03, gone),
    "garbled textures (12%)": (-0.12, scramble),
}


def runs_of(cfg, name):
    known = regress.load_known(cfg, name)
    if known:
        return known["folders"], ""
    d = regress.known_dir(cfg, name, candidate=True)
    return sorted(os.path.dirname(p) for p in glob.glob(os.path.join(d, "*", "result.json"))), " (candidates, not approved)"


def judge(cfg, names, run):
    """A run that wasn't used for the tolerances, against those that were."""
    for name in names:
        folders, label = runs_of(cfg, name)
        folder = os.path.join(run, name)
        if not folders or not os.path.isdir(folder):
            continue
        r = regress.load_json(os.path.join(folder, "result.json"), {})
        olds = [regress.load_json(os.path.join(f, "result.json")) for f in folders]
        seen = {k for o in olds for k in o["notable"]}
        new = [k for k in r.get("notable", {}) if k not in seen]
        cps = regress.compare_pictures(cfg["games"][name], folder, folders)
        print(f"{name}{label}: " + ", ".join(f"{c['frame']} {c['verdict']} {c['off']:.0%}" for c in cps)
              + f"; exit {r.get('exit')}, {regress.steady_fps(r)[0]:.0f} fps (was "
              f"{regress.median([regress.steady_fps(o)[0] for o in olds]):.0f}), load {r.get('other_load')}%"
              + f"; fatal {r.get('fatal')}; new log lines {new[:3]}", flush=True)


def main():
    a = type("A", (), {"local": os.path.join(regress.HERE, "local.toml"), "swrc": None})
    cfg = regress.config(a)
    args = sys.argv[1:]
    run = args.pop(args.index("--judge") + 1) if "--judge" in args else None
    names = regress.pick(cfg, [x for x in args if x != "--judge"] or ["all"])
    if run:
        return judge(cfg, names, run)
    alarms = {}
    caught = {d: [0, 0] for d in DAMAGE}
    for name in names:
        folders, label = runs_of(cfg, name)
        if len(folders) < 3:
            print(f"{name}: needs 3 runs")
            continue
        g = cfg["games"][name]
        count, bad_runs, missed = {"pass": 0, "look": 0, "fail": 0}, 0, {}
        span = g.get("span", 60)
        sets = {cp: [[compare.features(p) for _, p in regress.pictures(f, cp, runner.spread(g, cp))]
                     for f in folders] for cp in g["checkpoints"]}
        for i, folder in enumerate(folders):
            alarm = False
            for cp in g["checkpoints"]:
                new = [compare.features(p) for _, p in regress.pictures(folder, cp, span)]
                rest = [s for k, s in enumerate(sets[cp]) if k != i and s]
                tol = compare.tolerances(rest)
                v = compare.judge(new, rest, tol)["verdict"]
                count[v] += 1
                alarm |= v != "pass"
                ims = [Image.open(p).convert("RGB") for _, p in regress.pictures(folder, cp, span)]
                for d, (share, f) in DAMAGE.items():
                    box = region(ims[0], abs(share), share < 0) if share else None
                    hurt = [compare.features(f(im, box)) for im in ims]
                    # A picture that the damage leaves as it was (black already) proves nothing.
                    if all(sum(x > 1 for x in compare.cost(a, b)) < 3 for a, b in zip(hurt, new)):
                        continue
                    hit = compare.judge(hurt, rest, tol)["verdict"] != "pass"
                    caught[d][0] += hit
                    caught[d][1] += 1
                    if not hit:
                        missed.setdefault(d, set()).add(cp)
            bad_runs += alarm
        alarms[name] = (count, bad_runs, len(folders))
        print(f"{name}{label}: unchanged runs: {count['pass']} pass, {count['look']} look, {count['fail']} fail; "
              f"{bad_runs} of {len(folders)} runs with an alarm", flush=True)
        for d, c in missed.items():
            print(f"    missed '{d}' at {sorted(c)}")
    n = [sum(c[v] for c, _, _ in alarms.values()) for v in ("pass", "look", "fail")]
    if sum(n):
        print(f"\nfalse alarms: {n[1] + n[2]} of {sum(n)} checkpoints ({(n[1] + n[2]) / sum(n):.1%}), "
              f"{sum(b for _, b, _ in alarms.values())} of {sum(t for _, _, t in alarms.values())} runs")
        for d, (k, t) in caught.items():
            print(f"  {d:28} noticed {k} of {t} ({k / max(t, 1):.0%})")


if __name__ == "__main__":
    main()
