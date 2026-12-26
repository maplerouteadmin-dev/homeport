#!/usr/bin/env python3
"""Disk janitor and worktree register (audit W1).

    python tools/janitor.py report [--out FILE] [--no-wsl] [--no-sizes]
    python tools/janitor.py clean [--dry-run]

`report` lists every worktree of this repository: branch, whether it is
merged (into a release tag or one of the integration branches), whether it
has uncommitted changes, last commit date, size, its cargo target folder
and its rig folder (and its WSL folder), then the folders nobody claims,
then what `clean` would delete, by class, with the sizes. It warns when a
watched drive has under 40 GB free.

`clean` deletes ONLY these four classes, which the storage rules let us
delete without asking because they are our own leftovers and can be made
again:
  1. cargo target folders of merged branches (none used in the last 2
     hours, none named on a running program's command line);
  2. generated C and object files in a recompile folder whose built module
     (game.dll / game.so) exists and is newer than every C file there;
  3. raw frame dumps (.bmp) in rig folders, older than 2 hours;
  4. leftover test temp folders (swrc-* / hp-* in the temp folders), older
     than a day.
Everything else is only listed. It never deletes a link or junction, or
anything inside one (rig folders link into the live game library), nothing
under a protected path, and nothing outside the build, rig and temp roots.

Settings: tools/janitor.local.json (untracked, in .gitignore), e.g.

    {
      "builds_root": "X:/builds",           worktrees and *-target folders
      "rig_root": "X:/tmp",                 rig folders (one per task)
      "temp_dirs": ["X:/tmp/temp"],         where tests leave temp folders
      "protected": ["X:/builds/live", "X:/Games"],   never touched
      "merged_into": ["rc045", "master"],   integration branches (v* tags always count)
      "drives": ["X:/", "C:/"],             free space to watch
      "wsl_distro": "Ubuntu-24.04"          its /root/* folders are listed (never cleaned)
    }

Without the file: builds_root = the folder holding most worktrees, no rig
root, the system temp folder, and the main worktree protected.
"""
import argparse
import json
import os
import re
import shutil
import subprocess
import sys
import tempfile
import time

ROOT = os.path.normpath(os.path.join(os.path.dirname(os.path.abspath(__file__)), ".."))
LOCAL = os.path.join(ROOT, "tools", "janitor.local.json")
WARN_GB = 40
RECENT = 2 * 3600
TEMP_AGE = 24 * 3600
TEMP_PREFIX = re.compile(r"^(swrc-|swrc_|hp-)[A-Za-z0-9_.-]+$")
GENERATED = re.compile(r"^swrc_(funcs_[A-Za-z0-9_]+|table|glue)\.(c|o|obj)$")
MODULES = ("game.dll", "game.so", "game.dylib")


def norm(p):
    return os.path.normcase(os.path.normpath(os.path.abspath(p))).replace("\\", "/")


def git(*a, cwd=ROOT, check=True):
    r = subprocess.run(["git", "-C", cwd, *a], capture_output=True, text=True, errors="replace")
    if check and r.returncode:
        raise RuntimeError(r.stderr)
    return r.stdout


def is_link(path):
    try:
        return os.path.islink(path) or (hasattr(os.path, "isjunction") and os.path.isjunction(path))
    except OSError:
        return True


def size_of(path, stop_at_links=True):
    """Bytes under path, not following links or junctions; (bytes, files, has_link)."""
    total = files = 0
    has_link = False
    stack = [path]
    while stack:
        p = stack.pop()
        try:
            with os.scandir(p) as it:
                for e in it:
                    try:
                        if e.is_symlink() or (hasattr(e, "is_junction") and e.is_junction()):
                            has_link = True
                            continue
                        if e.is_dir(follow_symlinks=False):
                            stack.append(e.path)
                        else:
                            total += e.stat(follow_symlinks=False).st_size; files += 1
                    except OSError:
                        pass
        except OSError:
            pass
    return total, files, has_link


def gb(n):
    return f"{n / 1e9:7.2f} GB"


def newest_mtime(path):
    newest = 0
    for dp, dn, fn in os.walk(path):
        dn[:] = [d for d in dn if not is_link(os.path.join(dp, d))]
        for f in fn[:2000]:
            try:
                newest = max(newest, os.stat(os.path.join(dp, f)).st_mtime)
            except OSError:
                pass
        if len(fn) > 2000:
            break
    try:
        newest = max(newest, os.stat(path).st_mtime)
    except OSError:
        pass
    return newest


# ---------------------------------------------------------------- settings

def load_settings(worktrees):
    s = {}
    if os.path.exists(LOCAL):
        s = json.load(open(LOCAL, encoding="utf-8"))
    if not s.get("builds_root"):
        parents = {}
        for w in worktrees:
            parents[os.path.dirname(w["path"])] = parents.get(os.path.dirname(w["path"]), 0) + 1
        s["builds_root"] = max(parents, key=parents.get) if parents else os.path.dirname(ROOT)
    s.setdefault("rig_root", None)
    s.setdefault("temp_dirs", [tempfile.gettempdir()])
    s.setdefault("protected", [])
    s["protected"] = [norm(p) for p in s["protected"]] + [norm(worktrees[0]["path"])] if worktrees else []
    # Folders the protected places link to are protected too (the game
    # library links into some rig folders: those are live).
    s["protected"] += link_targets([p for p in s["protected"] if os.path.isdir(p)])
    s.setdefault("merged_into", ["master"])
    s.setdefault("drives", [os.path.splitdrive(ROOT)[0] + "/" if os.name == "nt" else "/"])
    s.setdefault("wsl_distro", None)
    return s


def link_targets(roots, depth=4):
    out = []
    for r in roots:
        stack = [(r, 0)]
        while stack:
            p, d = stack.pop()
            try:
                entries = list(os.scandir(p))
            except OSError:
                continue
            for e in entries:
                try:
                    if e.is_symlink() or (hasattr(e, "is_junction") and e.is_junction()):
                        t = os.readlink(e.path)
                        if t.startswith("\\\\?\\"):
                            t = t[4:]
                        out.append(norm(t if os.path.isabs(t) else os.path.join(p, t)))
                    elif e.is_dir(follow_symlinks=False) and d < depth:
                        stack.append((e.path, d + 1))
                except OSError:
                    pass
    return out


def protected(path, s):
    p = norm(path)
    return any(p == q or p.startswith(q.rstrip("/") + "/") for q in s["protected"])


def inside_roots(path, s):
    p = norm(path)
    roots = [s["builds_root"]] + ([s["rig_root"]] if s["rig_root"] else []) + list(s["temp_dirs"])
    return any(p.startswith(norm(r).rstrip("/") + "/") for r in roots if r)


# ---------------------------------------------------------------- facts

def worktrees():
    out, cur = [], {}
    for line in git("worktree", "list", "--porcelain").splitlines() + [""]:
        if not line:
            if cur:
                out.append(cur); cur = {}
            continue
        k, _, v = line.partition(" ")
        if k == "worktree":
            cur = {"path": os.path.normpath(v), "branch": None, "head": None, "prunable": False}
        elif k == "branch":
            cur["branch"] = v.replace("refs/heads/", "")
        elif k == "HEAD":
            cur["head"] = v
        elif k == "prunable":
            cur["prunable"] = True
    return out


def merged_sets(s):
    """{branch: ref it is merged into} for v* tags and the integration branches."""
    refs = [r.strip() for r in git("tag", "--list", "v*", "--sort=-creatordate").split()]
    refs = list(dict.fromkeys(list(s["merged_into"]) + refs))
    merged = {}
    for ref in refs:
        r = subprocess.run(["git", "-C", ROOT, "for-each-ref", f"--merged={ref}", "--format=%(refname:short)", "refs/heads"],
                           capture_output=True, text=True)
        if r.returncode:
            continue
        for b in r.stdout.split():
            if b != ref:
                merged.setdefault(b, ref)
    return merged


def branch_dates():
    out = {}
    for line in git("for-each-ref", "--format=%(refname:short)\t%(committerdate:short)", "refs/heads").splitlines():
        b, _, d = line.partition("\t")
        out[b] = d
    return out


def running_command_lines():
    try:
        if os.name == "nt":
            r = subprocess.run(["powershell", "-NoProfile", "-Command",
                                "Get-CimInstance Win32_Process | ForEach-Object { $_.CommandLine }"],
                               capture_output=True, text=True, errors="replace", timeout=60)
            return [norm_cmd(l) for l in r.stdout.splitlines() if l.strip()]
        r = subprocess.run(["ps", "-eo", "args"], capture_output=True, text=True, timeout=30)
        return [norm_cmd(l) for l in r.stdout.splitlines()]
    except Exception:
        return None


def norm_cmd(line):
    return line.replace("\\", "/").lower()


def in_use(path, cmdlines):
    if cmdlines is None:
        return True  # can't tell: treat as in use
    p = norm(path).lower()
    return any(p in c for c in cmdlines)


def rig_for(w, rigs):
    """The rig folder of a worktree: same name as the worktree or branch, else
    the part before the first '-' (marked as a guess)."""
    names = [os.path.basename(w["path"])] + ([w["branch"]] if w["branch"] else [])
    for n in names:
        if n in rigs:
            return n, False
    for n in names:
        base = re.split(r"[-_]", n)[0]
        if base in rigs and len(base) >= 3:
            return base, True
    return None, False


def wsl_folders(distro):
    if not distro:
        return {}
    script = os.path.join(tempfile.gettempdir(), f"janitor-wsl-{os.getpid()}.sh")
    open(script, "w", newline="\n").write("for d in /root/*/; do du -sm \"$d\" 2>/dev/null; done\n")
    p = script.replace("\\", "/")
    wp = f"/mnt/{p[0].lower()}{p[2:]}" if re.match(r"^[A-Za-z]:", p) else p
    try:
        r = subprocess.run(["wsl.exe", "-d", distro, "-u", "root", "--", "bash", wp], capture_output=True, text=True,
                           timeout=300, env=dict(os.environ, MSYS_NO_PATHCONV="1"))
        out = {}
        for line in r.stdout.splitlines():
            mb, _, d = line.partition("\t")
            if d:
                out[d.rstrip("/").rsplit("/", 1)[-1]] = int(mb) * 1_000_000
        return out
    except Exception:
        return {}
    finally:
        os.remove(script)


# ---------------------------------------------------------------- the classes

def candidates(s, wts, merged, cmdlines, sizes=True):
    """[(class, path, bytes, note)] that clean would delete; [(path, why)] held back."""
    now = time.time()
    out, held = [], []
    builds = s["builds_root"]
    by_name = {}
    for w in wts:
        by_name[os.path.basename(w["path"])] = w
    # 1. targets of merged branches
    seen = set()
    for w in wts:
        b = w["branch"]
        if not b or b not in merged:
            continue
        name = os.path.basename(w["path"])
        for t in {os.path.join(builds, f"{name}-target"), os.path.join(builds, f"{b}-target"),
                  os.path.join(w["path"], "target"), os.path.join(w["path"], "target-gate")}:
            if norm(t) in seen or not os.path.isdir(t):
                continue
            seen.add(norm(t))
            why = hold_reason(t, s, cmdlines, now, check_recent=True)
            if not why and os.path.isdir(w["path"]) and git("status", "--porcelain", "--untracked-files=no", cwd=w["path"], check=False).strip():
                why = "its worktree has uncommitted changes (work in progress)"
            if why:
                held.append((t, why)); continue
            n = size_of(t)[0] if sizes else 0
            out.append(("1 target of a merged branch", t, n, f"{b} merged into {merged[b]}"))
    # 2. generated C and objects where the module exists
    roots = [r for r in [s["rig_root"]] if r]
    for r in roots:
        for dp, dn, fn in os.walk(r):
            dn[:] = [d for d in dn if not is_link(os.path.join(dp, d)) and not protected(os.path.join(dp, d), s)]
            if protected(dp, s):
                dn[:] = []
                continue
            mods = [m for m in MODULES if m in fn]
            gen = [f for f in fn if GENERATED.match(f)]
            if not mods or not gen:
                continue
            mod_t = max(os.stat(os.path.join(dp, m)).st_mtime for m in mods)
            c_t = max((os.stat(os.path.join(dp, f)).st_mtime for f in gen if f.endswith(".c")), default=0)
            if c_t > mod_t:
                held.append((dp, "C files newer than the module (a build may be running or failed)")); continue
            if now - mod_t < RECENT:
                held.append((dp, "module built in the last 2 hours")); continue
            if in_use(dp, cmdlines):
                held.append((dp, "named on a running program's command line")); continue
            n = sum(os.stat(os.path.join(dp, f)).st_size for f in gen)
            out.append(("2 generated C/objects (module exists)", dp, n, f"{len(gen)} files beside {mods[0]}"))
    # 3. raw frame dumps
    for r in roots:
        for dp, dn, fn in os.walk(r):
            dn[:] = [d for d in dn if not is_link(os.path.join(dp, d)) and not protected(os.path.join(dp, d), s)]
            if protected(dp, s):
                dn[:] = []
                continue
            bmps = [f for f in fn if f.lower().endswith(".bmp")]
            old = []
            for f in bmps:
                p = os.path.join(dp, f)
                try:
                    st = os.stat(p, follow_symlinks=False)
                except OSError:
                    continue
                if now - st.st_mtime >= RECENT and not is_link(p):
                    old.append((p, st.st_size))
            if old:
                out.append(("3 raw frame dumps (.bmp)", dp, sum(x[1] for x in old), f"{len(old)} .bmp files"))
    # 4. leftover test temp folders
    for t in s["temp_dirs"]:
        if not os.path.isdir(t):
            continue
        for e in os.scandir(t):
            if not TEMP_PREFIX.match(e.name) or e.is_symlink() or (hasattr(e, "is_junction") and e.is_junction()):
                continue
            if not e.is_dir(follow_symlinks=False):
                continue
            age = now - newest_mtime(e.path)
            if age < TEMP_AGE:
                continue
            if in_use(e.path, cmdlines):
                held.append((e.path, "named on a running program's command line")); continue
            n, _, has_link = size_of(e.path)
            if has_link:
                held.append((e.path, "has a link or junction inside")); continue
            out.append(("4 leftover test temp folder", e.path, n, f"untouched for {age / 86400:.0f} days"))
    return out, held


def hold_reason(path, s, cmdlines, now, check_recent):
    if protected(path, s):
        return "protected"
    if not inside_roots(path, s):
        return "outside the build, rig and temp roots"
    if is_link(path):
        return "a link or junction"
    if check_recent and now - newest_mtime(path) < RECENT:
        return "used in the last 2 hours"
    if in_use(path, cmdlines):
        return "named on a running program's command line"
    return None


# ---------------------------------------------------------------- commands

def free_space(drives):
    out = []
    for d in drives:
        try:
            u = shutil.disk_usage(d)
            out.append((d, u.free, u.total))
        except OSError:
            pass
    return out


def cmd_report(a):
    t0 = time.time()
    wts = worktrees()
    s = load_settings(wts)
    merged = merged_sets(s)
    dates = branch_dates()
    cmdlines = running_command_lines()
    rigs = {}
    if s["rig_root"] and os.path.isdir(s["rig_root"]):
        rigs = {e.name: e.path for e in os.scandir(s["rig_root"]) if e.is_dir(follow_symlinks=False) or is_link(e.path)}
    wsl = {} if a.no_wsl else wsl_folders(s.get("wsl_distro"))
    L = []
    say = L.append
    say("# Homeport disk janitor report (tools/janitor.py report)")
    say(f"made: {time.strftime('%Y-%m-%d %H:%M')}   repository: {len(wts)} worktrees, {len(dates)} branches")
    say(f"builds root: {s['builds_root']}   rig root: {s['rig_root']}   temp: {', '.join(s['temp_dirs'])}")
    say(f"merged means: contained in a v* tag or in {', '.join(s['merged_into'])}")
    say("protected: " + ", ".join(sorted(set(s["protected"]))))
    say("")
    say("## Free space")
    warn = False
    for d, free, total in free_space(s["drives"]):
        flag = "  WARNING: under 40 GB free" if free < WARN_GB * 1e9 else ""
        warn |= bool(flag)
        say(f"{d:<6} {gb(free)} free of {gb(total)}{flag}")
    say("")
    say("## Worktrees")
    say("worktree | branch | merged | dirty | last commit | size | target (size) | rig (size) | wsl (size)")
    claimed_targets, claimed_rigs = set(), set()
    rows = []
    tot = {"wt": 0, "target": 0, "rig": 0}
    rig_sizes, claimed_rigs_counted = {}, set()
    for i, w in enumerate(wts):
        name = os.path.basename(w["path"])
        b = w["branch"] or "(detached)"
        m = merged.get(w["branch"], "") if w["branch"] else ""
        if w["branch"] and not m:
            m = "no"
        dirty = "?"
        if os.path.isdir(w["path"]):
            st = git("status", "--porcelain", "--untracked-files=no", cwd=w["path"], check=False)
            dirty = "yes" if st.strip() else "no"
        else:
            dirty = "MISSING"
        date = dates.get(w["branch"], "") if w["branch"] else git("log", "-1", "--format=%cs", w["head"] or "HEAD", check=False).strip()
        wsize = size_of(w["path"])[0] if (not a.no_sizes and os.path.isdir(w["path"])) else 0
        tparts = []
        for t in dict.fromkeys([os.path.join(s["builds_root"], f"{name}-target"),
                                os.path.join(s["builds_root"], f"{w['branch']}-target") if w["branch"] else None,
                                os.path.join(w["path"], "target"), os.path.join(w["path"], "target-gate")]):
            if t and os.path.isdir(t):
                claimed_targets.add(norm(t))
                n = 0 if a.no_sizes else size_of(t)[0]
                tot["target"] += n
                tparts.append(f"{os.path.basename(t) if os.path.dirname(t) == s['builds_root'] else name + '/' + os.path.basename(t)} ({n / 1e9:.1f} GB)")
        rig, guess = rig_for(w, rigs)
        rpart = "-"
        if rig:
            claimed_rigs.add(rig)
            n = 0 if a.no_sizes else rig_sizes.setdefault(rig, size_of(rigs[rig])[0])
            if rig not in claimed_rigs_counted:
                claimed_rigs_counted.add(rig); tot["rig"] += n
            rpart = f"{rig}{' (guess)' if guess else ''}{' LINK' if is_link(rigs[rig]) else ''} ({n / 1e9:.1f} GB)"
        wpart = "-"
        for k in (name, w["branch"]):
            if k and k in wsl:
                wpart = f"/root/{k} ({wsl[k] / 1e9:.1f} GB)"
        tot["wt"] += wsize
        flag = " PROTECTED" if protected(w["path"], s) else ""
        rows.append(f"{name}{flag} | {b} | {m} | {dirty} | {date} | {wsize / 1e9:.2f} GB | {', '.join(tparts) or '-'} | {rpart} | {wpart}")
        if (i + 1) % 25 == 0:
            print(f"... {i + 1}/{len(wts)} worktrees", file=sys.stderr)
    L += rows
    say(f"total: worktrees {gb(tot['wt'])}, their targets {gb(tot['target'])}, their rigs {gb(tot['rig'])} (each rig counted once)")
    say("")
    say("## Target folders no worktree claims (listed only)")
    other_t = 0
    for e in sorted(os.scandir(s["builds_root"]), key=lambda e: e.name):
        if e.name.endswith("-target") and e.is_dir(follow_symlinks=False) and norm(e.path) not in claimed_targets:
            n = 0 if a.no_sizes else size_of(e.path)[0]
            other_t += n
            b = e.name[:-len("-target")]
            st = f"branch {b} merged into {merged[b]}" if b in merged else (f"branch {b} not merged" if b in dates else "no such branch")
            say(f"{e.name} | {n / 1e9:.2f} GB | {st}{' | PROTECTED' if protected(e.path, s) else ''}")
    say(f"total: {gb(other_t)}")
    say("")
    if rigs:
        say("## Rig folders no worktree claims (listed only)")
        other_r = 0
        for n_ in sorted(set(rigs) - claimed_rigs):
            p = rigs[n_]
            if is_link(p):
                say(f"{n_} | LINK (not followed)"); continue
            n = 0 if a.no_sizes else size_of(p)[0]
            other_r += n
            say(f"{n_} | {n / 1e9:.2f} GB")
        say(f"total: {gb(other_r)}")
        say("")
    if wsl:
        say("## WSL /root folders (listed only)")
        for k in sorted(wsl, key=lambda k: -wsl[k]):
            say(f"/root/{k} | {wsl[k] / 1e9:.2f} GB")
        say(f"total: {gb(sum(wsl.values()))}")
        say("")
    cands, held = candidates(s, wts, merged, cmdlines, sizes=not a.no_sizes)
    say("## What `clean` would delete (the four approved classes)")
    by = {}
    for c, p, n, note in cands:
        by.setdefault(c, []).append((p, n, note))
    for c in sorted(by):
        items = by[c]
        say(f"### class {c}: {len(items)} items, {gb(sum(x[1] for x in items))}")
        for p, n, note in sorted(items, key=lambda x: -x[1]):
            say(f"  {gb(n)}  {p.replace(chr(92), '/')}  ({note})")
    say(f"clean total: {gb(sum(x[2] for x in cands))} in {len(cands)} items")
    say("")
    if held:
        say("## Held back (would be in a class, but not deleted)")
        for p, why in held:
            say(f"  {p.replace(chr(92), '/')}: {why}")
        say("")
    if cmdlines is None:
        say("note: could not read running programs' command lines: clean would hold everything back")
    say(f"report took {time.time() - t0:.0f} s")
    text = "\n".join(L) + "\n"
    if a.out:
        open(a.out, "w", encoding="utf-8", newline="\n").write(text)
        print(f"wrote {a.out}")
    else:
        sys.stdout.write(text)
    if warn:
        print("WARNING: a watched drive has under 40 GB free", file=sys.stderr)
    return 0


def cmd_clean(a):
    wts = worktrees()
    s = load_settings(wts)
    merged = merged_sets(s)
    cmdlines = running_command_lines()
    if cmdlines is None:
        print("can't read running programs' command lines: nothing deleted"); return 2
    cands, held = candidates(s, wts, merged, cmdlines)
    freed = 0
    for c, p, n, note in cands:
        if protected(p, s) or not inside_roots(p, s) or is_link(p):
            print(f"SKIP {p}: protected, outside the roots or a link"); continue
        if a.dry_run:
            print(f"would delete [{c}] {p} ({gb(n).strip()})"); freed += n; continue
        if c.startswith("2 "):
            for f in os.listdir(p):
                if GENERATED.match(f) and not is_link(os.path.join(p, f)):
                    os.remove(os.path.join(p, f))
        elif c.startswith("3 "):
            now = time.time()
            for f in os.listdir(p):
                q = os.path.join(p, f)
                if f.lower().endswith(".bmp") and not is_link(q) and now - os.stat(q).st_mtime >= RECENT:
                    os.remove(q)
        else:
            if size_of(p)[2]:
                print(f"SKIP {p}: a link or junction inside"); continue
            shutil.rmtree(p, ignore_errors=True)
        print(f"deleted [{c}] {p} ({gb(n).strip()})")
        freed += n
    for p, why in held:
        print(f"held back {p}: {why}")
    print(f"{'would free' if a.dry_run else 'freed'} {gb(freed).strip()}")
    for d, free, total in free_space(s["drives"]):
        if free < WARN_GB * 1e9:
            print(f"WARNING: {d} has {gb(free).strip()} free (under 40 GB)")
    return 0


def main():
    ap = argparse.ArgumentParser(description=__doc__, formatter_class=argparse.RawDescriptionHelpFormatter)
    sub = ap.add_subparsers(dest="cmd", required=True)
    p = sub.add_parser("report")
    p.add_argument("--out")
    p.add_argument("--no-wsl", action="store_true")
    p.add_argument("--no-sizes", action="store_true")
    p.set_defaults(fn=cmd_report)
    p = sub.add_parser("clean")
    p.add_argument("--dry-run", action="store_true")
    p.set_defaults(fn=cmd_clean)
    a = ap.parse_args()
    return a.fn(a)


if __name__ == "__main__":
    sys.exit(main())
