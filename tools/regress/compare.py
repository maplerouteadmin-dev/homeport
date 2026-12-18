"""Tells whether a picture still looks like the known good ones.

Scenes animate and loading times drift, so no two runs give the same pixels.
A picture is cut into 16x9 tiles, and each tile described by a few coarse
figures: its colour, its contrast, how much fine detail it holds, and where
its light and dark parts are (4x4). A new picture is compared with every known
good one taken near that checkpoint in several runs, and the closest counts.
How far a tile may be off is learned per checkpoint from how much the known
good runs differ among themselves: a still menu is held to little, a crowd or
a fire to much.
"""
from PIL import Image, ImageChops, ImageFilter

TX, TY = 16, 9
TILES = TX * TY
SUB = 4
# What counts as one unit of difference in a tile that never changes.
RGB_UNIT, CONTRAST_UNIT, DETAIL_UNIT, SHAPE_UNIT = 10.0, 9.0, 2.5, 11.0
# "look": this many tiles out of tolerance, or this many out by half again
# (chosen with measure.py). "fail": this share of the tiles.
LOOK, CLEAR, CLEAR_BY = 5, 3, 1.5
FAIL = 0.30


def features(im):
    if isinstance(im, str):
        with Image.open(im) as f:
            im = f.convert("RGB")
    im = im.convert("RGB")
    if im.size != (640, 360):
        im = im.resize((640, 360), Image.Resampling.BOX)
    box = Image.Resampling.BOX
    rgb = list(im.resize((TX, TY), box).get_flattened_data())
    grey = im.convert("L")
    fine = ImageChops.difference(grey, grey.filter(ImageFilter.BoxBlur(2))).convert("F").resize((TX, TY), box)
    sub = list(grey.convert("F").resize((TX * SUB, TY * SUB), box).get_flattened_data())
    shape, contrast = [], []
    g = grey.convert("F")
    mean = list(g.resize((TX, TY), box).get_flattened_data())
    sq = list(ImageChops.multiply(grey, grey).convert("F").resize((TX, TY), box).get_flattened_data())
    for ty in range(TY):
        for tx in range(TX):
            i = ty * TX + tx
            m = mean[i]
            shape.append([sub[(ty * SUB + y) * TX * SUB + tx * SUB + x] - m for y in range(SUB) for x in range(SUB)])
            contrast.append(max(0.0, sq[i] * 255 - m * m) ** 0.5)
    return {"rgb": rgb, "detail": list(fine.get_flattened_data()), "shape": shape, "contrast": contrast}


def cost(a, b):
    """Per tile: how many units two pictures differ by."""
    out = []
    for i in range(TILES):
        p, q = a["rgb"][i], b["rgb"][i]
        c = max(abs(p[0] - q[0]), abs(p[1] - q[1]), abs(p[2] - q[2])) / RGB_UNIT
        c = max(c, abs(a["contrast"][i] - b["contrast"][i]) / CONTRAST_UNIT)
        e, f = a["detail"][i], b["detail"][i]
        c = max(c, abs(e - f) / (DETAIL_UNIT + 0.3 * max(e, f)))
        s, t = a["shape"][i], b["shape"][i]
        c = max(c, (sum((x - y) ** 2 for x, y in zip(s, t)) / len(s)) ** 0.5 / SHAPE_UNIT)
        out.append(c)
    return out


# ---- tolerances ----------------------------------------------------------------

def closest(f, refs, tol):
    """The known good picture nearest to f: (its index, cost per tile / tolerance).

    A tile also counts as right when it is nearly the same in another picture
    of that checkpoint: a cloud's shadow and a wandering animal don't keep step."""
    best, own = None, [9.0] * TILES
    for k, r in enumerate(refs):
        raw = cost(f, r)
        own = [min(a, b) for a, b in zip(own, raw)]
        c = [x / t for x, t in zip(raw, tol)]
        total = sum(min(x, 4.0) for x in c)
        if best is None or total < best[0]:
            best = (total, k, c)
    return best[1], [min(a, b) for a, b in zip(best[2], own)]


def tolerances(runs):
    """Per tile, from known good runs of one checkpoint (a list of feature
    lists, one per run): each run's pictures against the other runs'."""
    worst = [0.0] * TILES
    flat = [1.0] * TILES
    for i, run in enumerate(runs):
        others = [f for k, r in enumerate(runs) if k != i for f in r]
        if not others:
            continue
        for f in run:
            _, c = closest(f, others, flat)
            worst = [max(w, x) for w, x in zip(worst, c)]
    # What moves in one tile may move in the next one another time.
    out = []
    for ty in range(TY):
        for tx in range(TX):
            near = [worst[y * TX + x] for y in range(max(0, ty - 1), min(TY, ty + 2))
                    for x in range(max(0, tx - 1), min(TX, tx + 2))]
            out.append(1.0 + 1.25 * max(worst[ty * TX + tx], 0.7 * max(near)))
    return out


def judge(new, runs, tol, slack=1.0):
    """One checkpoint of a new run against the known good runs.

    Every picture of the new run near the checkpoint is compared; the middle
    one (by tiles off) counts, so one unlucky moment is no alarm and a fault
    seen most of the time is one."""
    refs = [f for r in runs for f in r]
    seen = []
    for n, f in enumerate(new):
        k, c = closest(f, refs, tol)
        bad = [i for i, x in enumerate(c) if x > slack]
        clear = sum(x > CLEAR_BY * slack for x in c)
        seen.append((max(len(bad) / LOOK, clear / CLEAR), n, k, bad))
    seen.sort()
    score, n, k, bad = seen[len(seen) // 2]
    share = len(bad) / TILES
    # How much this checkpoint can tell: tiles held to a tight tolerance.
    firm = sum(t < 2.5 for t in tol) / TILES
    verdict = "fail" if share >= FAIL else "look" if score >= 1 else "pass"
    return {"verdict": verdict, "off": round(share, 3), "new": n, "known": k, "tiles": bad, "firm": round(firm, 2)}
