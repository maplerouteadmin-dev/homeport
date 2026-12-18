"""Checks that the games still start, draw and run as they did.

  python regress.py run core                 the core games, against their known good runs
  python regress.py run rotate               the next few of the others (remembers where it was)
  python regress.py run all | <game> ...     everything, or these
      --settings player                      at the player's own graphics settings
  python regress.py learn <game> ... [-n 3]  make candidate known good runs and a page to look at
  python regress.py accept <game> [...]      take the candidates over, once a person has looked
  python regress.py list                     the games, and what each has

run exits 0 when all passed, 1 when a game failed, 2 when one needs a look,
3 when some game was not run, 4 when the disk is nearly full. See README.md in this folder.
"""
import argparse
import datetime
import glob
import json
import os
import re
import shutil
import sys
import time
import tomllib

import compare
import report
import runner

HERE = os.path.dirname(os.path.abspath(__file__))
SLOW, VERY_SLOW = 0.88, 0.65   # of the known good frame rate
BUSY = 25                      # % of the CPU in use by others: the frame rate isn't judged


def load(path):
    with open(path, "rb") as f:
        return tomllib.load(f)


def save_json(path, v):
    tmp = path + ".tmp"
    with open(tmp, "w", encoding="utf-8") as f:
        json.dump(v, f, indent=1)
    os.replace(tmp, path)


def load_json(path, default=None):
    try:
        with open(path, encoding="utf-8") as f:
            return json.load(f)
    except (OSError, ValueError):
        return default


def config(a):
    if not os.path.exists(a.local):
        sys.exit(f"No {a.local}: copy local.example.toml there and fill in this machine's folders.")
    cfg = load(a.local)
    games = load(os.path.join(HERE, "games.toml"))
    cfg["games"] = {k: v for k, v in games["game"].items()}
    cfg["core"], cfg["rotate_by"] = games["core"], games.get("rotate_by", 3)
    for k, v in cfg.get("game", {}).items():  # this machine's own changes
        cfg["games"].setdefault(k, {}).update(v)
    if a.swrc:
        cfg["swrc"] = os.path.abspath(a.swrc)
    for k in ("work", "games_root", "saves_root", "swrc", "xlate"):
        if k not in cfg:
            sys.exit(f"{a.local}: {k} is missing")
    os.makedirs(cfg["work"], exist_ok=True)
    return cfg


def pick(cfg, names):
    out = []
    for n in names:
        if n == "core":
            out += cfg["core"]
        elif n == "all":
            out += cfg["core"] + [g for g in cfg["games"] if g not in cfg["core"]]
        elif n == "rotate":
            rest = [g for g in cfg["games"] if g not in cfg["core"]]
            last = (load_json(os.path.join(cfg["work"], "state.json")) or {}).get("last_rotated")
            i = rest.index(last) + 1 if last in rest else 0
            out += [rest[(i + k) % len(rest)] for k in range(min(cfg["rotate_by"], len(rest)))]
        elif n in cfg["games"]:
            out.append(n)
        else:
            sys.exit(f"No game {n!r}; there are: {', '.join(cfg['games'])}")
    return list(dict.fromkeys(out))


def settings_text(cfg, which):
    """The [graphics] a run uses: fixed ones, or a copy of the player's."""
    if which == "default":
        g = {"resolution_scale": 1.0, "anisotropy": 16, "fsr": False, "fxaa": True, "handheld": False}
    else:
        path = os.path.expandvars(cfg.get("player_settings", ""))
        if not os.path.isfile(path):
            sys.exit("player_settings in the local config names no file")
        g = load(path).get("graphics", {})
    fmt = lambda v: str(v).lower() if isinstance(v, bool) else repr(v)
    return "[graphics]\n" + "".join(f"{k} = {fmt(v)}\n" for k, v in g.items() if isinstance(v, (bool, int, float)))


# ---- known good runs -----------------------------------------------------------

def known_dir(cfg, name, candidate=False):
    return os.path.join(cfg["work"], "candidates" if candidate else "known", name)


def pictures(folder, cp, span):
    """(frame, path) of the pictures kept around a checkpoint."""
    out = []
    for p in sorted(glob.glob(os.path.join(folder, "pics", "*.jpg"))):
        n = int(os.path.basename(p)[:5])
        if abs(n - cp) <= span:
            out.append((n, p))
    return out


def load_known(cfg, name):
    d = known_dir(cfg, name)
    info = load_json(os.path.join(d, "known.json"))
    if not info:
        return None
    info["folders"] = [os.path.join(d, r) for r in info["runs"]]
    info["results"] = [load_json(os.path.join(f, "result.json")) for f in info["folders"]]
    return info


# ---- comparing -----------------------------------------------------------------

def median(v):
    v = sorted(v)
    return v[len(v) // 2] if v else 0.0


def steady_fps(r, skip=600):
    """The middle frame rate after start-up, and the share of slow stretches."""
    v = [f for n, f in r["fps"] if n >= skip]
    m = median(v)
    return m, (sum(f < 0.8 * m for f in v) / len(v) if v else 0.0)


def compare_pictures(game, folder, known_folders, slack=1.0):
    """Each checkpoint's verdict."""
    span = game.get("span", 60)
    out = []
    for cp in game["checkpoints"]:
        new = pictures(folder, cp, span)
        old = [pictures(f, cp, runner.spread(game, cp)) for f in known_folders]
        old = [o for o in old if o]
        if not new or not old:
            out.append({"frame": cp, "verdict": "fail" if old else "look", "off": 1.0, "tiles": [], "firm": 0,
                        "why": "no picture of this run" if old else "no known good picture"})
            continue
        feats = [[compare.features(p) for _, p in o] for o in old]
        j = compare.judge([compare.features(p) for _, p in new], feats, compare.tolerances(feats), slack)
        flat = [p for o in old for p in o]
        j.update(frame=cp, new_pic=new[j["new"]][1], known_pic=flat[j["known"]][1])
        out.append(j)
    return out


def verdict(game, r, folder, known, slack=1.0):
    """{"verdict", "why": [...], "checkpoints": [...], fps figures}."""
    if "not_run" in r:
        return {"verdict": "not run", "why": [r["not_run"]], "checkpoints": []}
    fails, looks, notes = [], [], []
    fps, _ = steady_fps(r)
    if known is None:
        return {"verdict": "look", "why": ["no known good runs yet (learn, then accept)"], "checkpoints": [], "fps": fps}
    olds = known["results"]
    if r["exit"] not in {o["exit"] for o in olds}:
        fails.append(f"exit code {r['exit']} (was {olds[0]['exit']})")
    if r["frames"] < game["frames"]:
        fails.append(f"stopped at frame {r['frames']} of {game['frames']}")
    new_fatal = [x for x in r["fatal"] if not any(x in o["fatal"] for o in olds)]
    if new_fatal:
        fails.append("log: " + new_fatal[0])
    seen = {k for o in olds for k in o["notable"]}
    new_lines = [k for k in r["notable"] if k not in seen]
    if new_lines:
        looks.append(f"{len(new_lines)} new kind{'s' if len(new_lines) > 1 else ''} of log line: {new_lines[0]}")
    old_fps = median([steady_fps(o)[0] for o in olds])
    ratio = fps / old_fps if old_fps else 1.0
    if ratio < SLOW:
        text = f"{fps:.0f} fps (was {old_fps:.0f})"
        if r["other_load"] >= BUSY:
            notes.append(f"{text}, not judged: other programs used {r['other_load']}% of the CPU")
        else:
            (fails if ratio < VERY_SLOW else looks).append(text)
    cps = compare_pictures(game, folder, known["folders"], slack)
    bad = [c for c in cps if c["verdict"] == "fail"]
    odd = [c for c in cps if c["verdict"] == "look"]
    if bad:
        fails.append("picture differs at frame " + ", ".join(str(c["frame"]) for c in bad))
    if odd:
        looks.append("picture partly differs at frame " + ", ".join(str(c["frame"]) for c in odd))
    v = "fail" if fails else "look" if looks else "pass"
    return {"verdict": v, "why": fails + looks + notes, "checkpoints": cps, "fps": fps, "old_fps": old_fps,
            "new_log_lines": new_lines}


# ---- commands --------------------------------------------------------------------

def stamp():
    return datetime.datetime.now().strftime("%Y%m%d-%H%M%S")


class Lock:
    """One check at a time: two would disturb each other's frame rates."""
    def __init__(self, cfg):
        self.path = os.path.join(cfg["work"], "running.lock")

    def __enter__(self):
        for _ in range(2):
            try:
                self.f = open(self.path, "x")
                self.f.write(str(os.getpid()))
                self.f.flush()
                return self
            except FileExistsError:
                try:  # left by a check that was killed (an open file can't be removed on Windows)
                    if time.time() - os.path.getmtime(self.path) > 12 * 3600 or runner.WIN:
                        os.remove(self.path)
                        continue
                except OSError:
                    pass
                break
        sys.exit("Another check is running (running.lock in the work folder).")

    def __exit__(self, *_):
        self.f.close()
        os.remove(self.path)


def one(cfg, name, folder, which, env=None, until=None):
    game = cfg["games"][name]
    wait = dict(cfg.get("wait", {}))
    if until:
        wait["max_minutes"] = min(wait.get("max_minutes", 60), max(0, (until - time.time()) / 60))
    print(f"{name}", flush=True)
    if (until and time.time() > until) or not runner.wait_until_free(wait, lambda s: print(s, flush=True)):
        return {"not_run": "the PC was in use until the time limit"}
    runner.check_disk(cfg)
    r = runner.run_game(game, cfg, folder, settings_text(cfg, which), env)
    r["settings"] = which
    save_json(os.path.join(folder, "result.json"), r)
    return r


def until_time(text):
    if not text:
        return None
    h, m = map(int, text.split(":"))
    now = datetime.datetime.now()
    t = now.replace(hour=h, minute=m, second=0, microsecond=0)
    return (t if t > now else t + datetime.timedelta(days=1)).timestamp()


def cmd_run(cfg, a):
    env = dict(x.split("=", 1) for x in a.env)
    out = os.path.join(cfg["work"], "runs", stamp() + ("-" + a.settings if a.settings != "default" else ""))
    os.makedirs(out)
    until, rows = until_time(a.until), []
    names = pick(cfg, a.games)
    rest = [g for g in cfg["games"] if g not in cfg["core"]]
    for name in names:
        folder = os.path.join(out, name)
        r = one(cfg, name, folder, a.settings, env, until)
        v = verdict(cfg["games"][name], r, folder, load_known(cfg, name))
        v.update(game=name, title=cfg["games"][name]["folder"], load=r.get("other_load"), exit=r.get("exit"),
                 build=r.get("build"), settings=a.settings, env=env)
        rows.append(v)
        print(f"  {v['verdict']}: {v.get('fps', 0):.0f} fps; {'; '.join(v['why']) or 'as before'}", flush=True)
        if "rotate" in a.games and name in rest and v["verdict"] != "not run":
            save_json(os.path.join(cfg["work"], "state.json"), {"last_rotated": name})
        save_json(os.path.join(out, "results.json"), rows)
        report.write(out, rows)  # after each game, so a page exists if the rest is cut short
    page = os.path.join(out, "report.html")
    report.redirect(os.path.join(cfg["work"], "latest.html" if a.settings == "default" else "latest-player.html"), page)
    prune(cfg)
    print("Report:", page)
    vs = {r["verdict"] for r in rows}
    return 1 if "fail" in vs else 2 if "look" in vs else 3 if "not run" in vs else 0


def prune(cfg):
    """Keeps the newest reports (its own folders only: they hold a results.json)."""
    old = sorted(d for d in glob.glob(os.path.join(cfg["work"], "runs", "*"))
                 if re.match(r"\d{8}-\d{6}", os.path.basename(d)) and os.path.exists(os.path.join(d, "results.json")))
    for d in old[:-cfg.get("keep_reports", 14)]:
        shutil.rmtree(d, ignore_errors=True)


def cmd_learn(cfg, a):
    for name in pick(cfg, a.games):
        d = known_dir(cfg, name, candidate=True)
        os.makedirs(d, exist_ok=True)
        for _ in range(a.runs):
            folder = os.path.join(d, stamp())
            r = one(cfg, name, folder, "default")
            if "not_run" in r:
                print("  not run:", r["not_run"])
                shutil.rmtree(folder, ignore_errors=True)
                break
            print(f"  exit {r['exit']}, {r['frames']} frames, {steady_fps(r)[0]:.0f} fps, load {r['other_load']}%, "
                  f"fatal: {r['fatal'] or 'none'}", flush=True)
        page = report.candidates(d, cfg["games"][name], name)
        print(f"Look at {page}, then: python regress.py accept {name}")
    return 0


def cmd_accept(cfg, a):
    """Moves candidate runs into the known good set. A person's decision: it
    wants an answer typed at a terminal, so no script or scheduler can give it."""
    if not sys.stdin.isatty():
        sys.exit("accept is for a person at a terminal, after looking at the pictures.")
    for name in pick(cfg, a.games):
        src, dst = known_dir(cfg, name, candidate=True), known_dir(cfg, name)
        runs = sorted(os.path.basename(os.path.dirname(p)) for p in glob.glob(os.path.join(src, "*", "result.json")))
        if a.from_run:
            src = os.path.abspath(a.from_run)
            runs = [name] if os.path.exists(os.path.join(src, name, "result.json")) else []
        if not runs:
            print(f"{name}: no candidate runs (make some with learn)")
            continue
        for r in runs:
            res = load_json(os.path.join(src, r, "result.json"))
            if res.get("settings") != "default":
                sys.exit(f"{name}: run {r} used the player's settings; known good runs are made at the fixed ones")
            if res["fatal"] or res["frames"] < cfg["games"][name]["frames"]:
                print(f"{name}: note that run {r} has {res['fatal'] or 'too few frames'}")
        print(f"{name}: {len(runs)} run(s) will {'join' if a.add else 'replace'} the known good set.")
        if not a.from_run:
            print(f"  Look at them first: {os.path.join(src, 'candidates.html')}")
        try:
            said = input(f"  Type {name} if you looked at the pictures and they are right: ").strip()
        except EOFError:
            said = ""
        if said != name:
            print("  Nothing changed.")
            continue
        old = load_json(os.path.join(dst, "known.json")) or {"runs": []}
        os.makedirs(dst, exist_ok=True)
        added = []
        for r in runs:
            new = r if r != name else stamp()
            (shutil.copytree if a.from_run else shutil.move)(os.path.join(src, r), os.path.join(dst, new))
            added.append(new)
        if not a.add:
            for r in old["runs"]:
                shutil.rmtree(os.path.join(dst, r), ignore_errors=True)
        info = {"runs": (old["runs"] if a.add else []) + added, "accepted": stamp(), "note": a.note}
        save_json(os.path.join(dst, "known.json"), info)
        if not a.from_run:
            shutil.rmtree(src, ignore_errors=True)
        print("  Accepted.")
    return 0


def cmd_list(cfg, _):
    for name, g in cfg["games"].items():
        k = load_known(cfg, name)
        c = len(glob.glob(os.path.join(known_dir(cfg, name, True), "*", "result.json")))
        print(f"{name:10} {'core' if name in cfg['core'] else '':5} {g['folder']:42} "
              f"{str(len(k['runs'])) + ' known good runs, accepted ' + k['accepted'] if k else 'no known good runs'}"
              f"{f', {c} candidates' if c else ''}{' (' + k['note'] + ')' if k and k.get('note') else ''}")
    return 0


def main():
    ap = argparse.ArgumentParser(description=__doc__, formatter_class=argparse.RawDescriptionHelpFormatter)
    ap.add_argument("--local", default=os.path.join(HERE, "local.toml"), help="this machine's folders")
    ap.add_argument("--swrc", help="the swrc to test instead of the local config's")
    sub = ap.add_subparsers(dest="cmd", required=True)
    p = sub.add_parser("run")
    p.add_argument("games", nargs="+")
    p.add_argument("--settings", choices=["default", "player"], default="default")
    p.add_argument("--until", help="HH:MM: start no game after this time")
    p.add_argument("--env", action="append", default=[], help="NAME=VALUE for the game (a debugging switch)")
    p = sub.add_parser("learn")
    p.add_argument("games", nargs="+")
    p.add_argument("-n", "--runs", type=int, default=3)
    p = sub.add_parser("accept")
    p.add_argument("games", nargs="+")
    p.add_argument("--add", action="store_true", help="keep the present known good runs too")
    p.add_argument("--from-run", help="a report's folder: accept what that run showed")
    p.add_argument("--note", default="")
    sub.add_parser("list")
    p = sub.add_parser("names", help="which games core, rotate or all stand for now")
    p.add_argument("games", nargs="+")
    a = ap.parse_args()
    cfg = config(a)
    if a.cmd == "names":
        print(" ".join(pick(cfg, a.games)))
        return 0
    if a.cmd in ("list", "accept"):
        return {"list": cmd_list, "accept": cmd_accept}[a.cmd](cfg, a)
    try:
        runner.check_disk(cfg)
        with Lock(cfg):
            return {"run": cmd_run, "learn": cmd_learn}[a.cmd](cfg, a)
    except runner.DiskFull as e:
        print(e, file=sys.stderr)
        return 4


if __name__ == "__main__":
    sys.exit(main())
