"""The HTML pages: one run's report, and candidate known good runs to look at."""
import datetime
import glob
import html
import os
import shutil

from PIL import Image, ImageDraw

import compare

CSS = """
:root{color-scheme:light dark;--pass:#2c7a4b;--look:#a86400;--fail:#c0362c;--none:#777}
body{font:15px/1.45 system-ui,sans-serif;margin:24px auto;max-width:1180px;padding:0 16px}
h1{font-size:22px;margin:0 0 4px} h2{font-size:17px;margin:26px 0 6px}
table{border-collapse:collapse;width:100%;margin-top:14px} td,th{text-align:left;padding:5px 10px 5px 0;border-bottom:1px solid #8884;vertical-align:top}
.v{font-weight:600;color:#fff;border-radius:4px;padding:1px 8px;white-space:nowrap}
.pass{background:var(--pass)}.look{background:var(--look)}.fail{background:var(--fail)}.none{background:var(--none)}
.pairs{display:grid;grid-template-columns:repeat(auto-fill,minmax(520px,1fr));gap:12px}
.pair{display:grid;grid-template-columns:1fr 1fr;gap:3px;font-size:13px} .pair img{width:100%;display:block}
.pair div{grid-column:1/3} .all{display:grid;grid-template-columns:repeat(5,1fr);gap:3px} .all img{width:100%}
summary{cursor:pointer;margin:6px 0} .dim{opacity:.7}
"""


def page(title, body):
    return (f"<!doctype html><html lang=en><meta charset=utf-8><meta name=viewport content='width=device-width'>"
            f"<title>{html.escape(title)}</title><style>{CSS}</style><body>{body}</body></html>")


def badge(v):
    return f"<span class='v {v if v in ('pass', 'look', 'fail') else 'none'}'>{v}</span>"


def outlined(src, dst, tiles):
    """The picture with the tiles that are off outlined."""
    with Image.open(src) as im:
        im = im.convert("RGB")
        d = ImageDraw.Draw(im)
        w, h = im.width / compare.TX, im.height / compare.TY
        for i in tiles:
            x, y = i % compare.TX * w, i // compare.TX * h
            d.rectangle([x + 1, y + 1, x + w - 2, y + h - 2], outline=(255, 40, 40))
        im.save(dst, quality=85)


def write(out, rows):
    pics = os.path.join(out, "pics")
    os.makedirs(pics, exist_ok=True)
    table, parts = "", ""
    for r in rows:
        g = r["game"]
        old = f"{r['old_fps']:.0f}" if r.get("old_fps") else "-"
        new = f"{r['fps']:.0f}" if "fps" in r else "-"
        load = f"{r['load']}%" if r.get("load") is not None else "-"
        table += (f"<tr><td>{badge(r['verdict'])}<td><a href='#{g}'>{html.escape(r['title'])}</a><td>{old}<td>{new}<td>{load}"
                  f"<td>{html.escape('; '.join(r['why'])) or '<span class=dim>as before</span>'}")
        pairs = ""
        for c in r["checkpoints"]:
            text = f"Frame {c['frame']} {badge(c['verdict'])} {c['off']:.0%} of the picture off"
            if c.get("why"):
                pairs += f"<div class=pair><div>{text}: {c['why']}</div></div>"
                continue
            if c["firm"] < 0.25:
                text += " <span class=dim>(a busy scene: only coarse faults show)</span>"
            a, b = f"pics/{g}-{c['frame']}-old.jpg", f"pics/{g}-{c['frame']}-new.jpg"
            if not os.path.exists(os.path.join(out, a)):
                shutil.copyfile(c["known_pic"], os.path.join(out, a))
                outlined(c["new_pic"], os.path.join(out, b), c["tiles"])
            pairs += (f"<div class=pair><div>{text}</div><img loading=lazy src='{a}' alt='known good'>"
                      f"<img loading=lazy src='{b}' alt='this run'></div>")
        extra = "".join(f"<li>{html.escape(k)}" for k in r.get("new_log_lines", []))
        parts += (f"<h2 id='{g}'>{badge(r['verdict'])} {html.escape(r['title'])}</h2>"
                  f"<details {'' if r['verdict'] == 'pass' else 'open'}><summary>{len(r['checkpoints'])} checkpoints: "
                  f"known good on the left, this run on the right</summary><div class=pairs>{pairs}</div>"
                  f"{'<p>New kinds of log line:<ul>' + extra + '</ul>' if extra else ''}</details>")
    n = {v: sum(r["verdict"] == v for r in rows) for v in ("pass", "look", "fail", "not run")}
    first = rows[0] if rows else {}
    sw = " ".join(f"{k}={v}" for k, v in (first.get("env") or {}).items())
    body = (f"<h1>Homeport check: {', '.join(f'{c} {v}' for v, c in n.items() if c)}</h1>"
            f"<div class=dim>{datetime.datetime.now():%Y-%m-%d %H:%M}, build {html.escape(str(next((r['build'] for r in rows if r.get('build')), '?')))}, "
            f"{'the player’s own' if first.get('settings') == 'player' else 'fixed'} graphics settings {html.escape(sw)}</div>"
            f"<table><tr><th>Result<th>Game<th>fps before<th>fps now<th>CPU used by others<th>Why</tr>{table}</table>{parts}")
    with open(os.path.join(out, "report.html"), "w", encoding="utf-8") as f:
        f.write(page("Homeport check", body))


def redirect(path, target):
    url = os.path.relpath(target, os.path.dirname(path)).replace("\\", "/")
    with open(path, "w", encoding="utf-8") as f:
        f.write(f"<!doctype html><meta http-equiv=refresh content='0;url={url}'><a href='{url}'>The newest report</a>")


def candidates(folder, game, name):
    """Every checkpoint of every candidate run, side by side."""
    runs = sorted(os.path.dirname(p) for p in glob.glob(os.path.join(folder, "*", "result.json")))
    body = (f"<h1>{html.escape(game['folder'])}: candidates</h1><p>Are these pictures right: nothing black, missing, "
            f"wrongly lit, garbled or without its text? Then <code>python regress.py accept {name}</code>.</p>")
    for cp in game["checkpoints"]:
        body += f"<h2>Frame {cp}</h2>"
        for r in runs:
            near = [p for p in sorted(glob.glob(os.path.join(r, "pics", "*.jpg")))
                    if abs(int(os.path.basename(p)[:5]) - cp) <= game.get("span", 60)]
            pick = [near[i * (len(near) - 1) // 4] for i in range(5)] if near else []
            body += "<div class=all>" + "".join(
                f"<img loading=lazy src='{os.path.relpath(p, folder).replace(os.sep, '/')}'>" for p in dict.fromkeys(pick)) + "</div>"
    out = os.path.join(folder, "candidates.html")
    with open(out, "w", encoding="utf-8") as f:
        f.write(page(f"{name}: candidates", body))
    return out
