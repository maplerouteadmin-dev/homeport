#!/usr/bin/env python3
"""Changelog fragments (audit W3): one small file per change in changes/,
gathered into CHANGELOG.md when a release is made, so merges stop
conflicting on CHANGELOG.md and nothing is renumbered when a hotfix jumps
the queue (a fragment names no version).

    python tools/changelog.py new <name>          start changes/<name>.md from the template
    python tools/changelog.py check               every fragment is well formed
    python tools/changelog.py preview             print the section a release would get
    python tools/changelog.py release 0.4.9 [--date "26 December 2026"] [--intro "One line."]
                                                  write it into CHANGELOG.md, delete the
                                                  fragments, print the announcement notes

A fragment (see changes/README.md):

    ---
    kind: fix                 game | feature | fix | speed | internal
    needs_prepare_again: no   no, or the games that must be prepared again
    needs_server: no          yes when swrc-server must be updated first
    required_update: no       yes for a security fix, a server or protocol
                              change, or a bug that breaks games or data
    ---
    - **What players notice, in bold.** Then the details, for players.

`internal` fragments are left out of CHANGELOG.md (players don't see them)
but listed in the release notes for the lead.
"""
import argparse
import datetime
import os
import re
import subprocess
import sys

ROOT = os.path.normpath(os.path.join(os.path.dirname(os.path.abspath(__file__)), ".."))
CHANGES = os.path.join(ROOT, "changes")
CHANGELOG = os.path.join(ROOT, "CHANGELOG.md")
KINDS = ["game", "feature", "fix", "speed", "internal"]
FIELDS = {"kind", "needs_prepare_again", "needs_server", "required_update", "order"}
TEMPLATE = """---
kind: fix
needs_prepare_again: no
needs_server: no
required_update: no
---
- **What players notice, in one bold sentence.** Then what changed, for
  players: what they see, what they have to do (nothing, prepare a game
  again, update), on which systems.
"""


def fragments():
    if not os.path.isdir(CHANGES):
        return []
    return sorted(f for f in os.listdir(CHANGES)
                  if f.endswith(".md") and not f.startswith("_") and f.lower() != "readme.md")


def parse(name):
    text = open(os.path.join(CHANGES, name), encoding="utf-8").read().replace("\r\n", "\n")
    errors, meta = [], {}
    m = re.match(r"---\n(.*?)\n---\n(.*)$", text, re.S)
    if not m:
        return None, [f"{name}: no header (--- ... ---) at the top"]
    for line in m.group(1).splitlines():
        if not line.strip() or line.lstrip().startswith("#"):
            continue
        k, sep, v = line.partition(":")
        k, v = k.strip(), v.split("#", 1)[0].strip()
        if not sep or k not in FIELDS:
            errors.append(f"{name}: unknown header line {line!r} (fields: {', '.join(sorted(FIELDS))})")
            continue
        meta[k] = v
    body = m.group(2).strip("\n")
    kind = meta.get("kind", "")
    if kind not in KINDS:
        errors.append(f"{name}: kind must be one of {', '.join(KINDS)} (is {kind!r})")
    for k in ("needs_server", "required_update"):
        if meta.get(k, "no") not in ("yes", "no"):
            errors.append(f"{name}: {k} must be yes or no")
    if not body.strip():
        errors.append(f"{name}: no text under the header")
    elif not body.lstrip().startswith("- "):
        errors.append(f"{name}: the text must be one or more '- ' list items, as in CHANGELOG.md")
    if "What players notice, in one bold sentence" in body:
        errors.append(f"{name}: still the template's text")
    try:
        order = int(meta.get("order", "50"))
    except ValueError:
        errors.append(f"{name}: order must be a number"); order = 50
    return {"name": name, "kind": kind, "order": order, "body": body,
            "prepare": meta.get("needs_prepare_again", "no"),
            "server": meta.get("needs_server", "no") == "yes",
            "required": meta.get("required_update", "no") == "yes"}, errors


def load_all():
    frags, errors = [], []
    for n in fragments():
        f, e = parse(n)
        errors += e
        if f:
            frags.append(f)
    frags.sort(key=lambda f: (KINDS.index(f["kind"]) if f["kind"] in KINDS else 99, f["order"], f["name"]))
    return frags, errors


def section(version, date, intro, frags):
    lines = [f"## {version} ({date})", ""]
    if intro:
        lines += [intro, ""]
    for f in frags:
        if f["kind"] != "internal":
            lines.append(f["body"])
    return "\n".join(lines).rstrip("\n") + "\n"


def notes(version, frags):
    out = [f"Release notes for {version} (for the lead; not written anywhere):"]
    player = [f for f in frags if f["kind"] != "internal"]
    out.append(f"- {len(player)} changes for players, {len(frags) - len(player)} internal")
    heads = []
    for f in player:
        m = re.match(r"-\s+\*\*(.+?)\*\*", f["body"])
        heads.append(m.group(1) if m else f["body"].splitlines()[0][2:80])
    if heads:
        out.append("- announcement skeleton:")
        out += [f"    * {h}" for h in heads]
    prep = sorted({p.strip() for f in frags if f["prepare"] not in ("no", "") for p in f["prepare"].split(",")})
    out.append("- games to prepare again: " + (", ".join(prep) if prep else "none"))
    srv = [f["name"] for f in frags if f["server"]]
    out.append("- server update needed first: " + (", ".join(srv) if srv else "no"))
    req = [f["name"] for f in frags if f["required"]]
    out.append("- required update (release_feed.py --require): " + (", ".join(req) if req else "no (pass --min-version with the current feed's value)"))
    internal = [f["name"] for f in frags if f["kind"] == "internal"]
    if internal:
        out.append("- internal (not in CHANGELOG.md): " + ", ".join(internal))
    return "\n".join(out)


def cmd_new(a):
    name = re.sub(r"[^A-Za-z0-9._-]+", "-", a.name).strip("-")
    path = os.path.join(CHANGES, name + ".md")
    if os.path.exists(path):
        print(f"{path} exists already"); return 1
    os.makedirs(CHANGES, exist_ok=True)
    open(path, "w", encoding="utf-8", newline="\n").write(TEMPLATE)
    print(f"wrote {os.path.relpath(path, ROOT)}: fill it in and commit it with the change")
    return 0


def cmd_check(a):
    frags, errors = load_all()
    for e in errors:
        print("ERROR", e)
    print(f"{len(frags)} fragments, {len(errors)} problems")
    return 1 if errors else 0


def cmd_preview(a):
    frags, errors = load_all()
    for e in errors:
        print("ERROR", e, file=sys.stderr)
    print(section(a.version or "next", "unreleased", a.intro, frags))
    print(notes(a.version or "next", frags))
    return 1 if errors else 0


def cmd_release(a):
    frags, errors = load_all()
    if errors:
        for e in errors:
            print("ERROR", e)
        print("fix the fragments first (python tools/changelog.py check)"); return 1
    if not frags:
        print("no fragments in changes/: nothing to release"); return 1
    date = a.date or f"{datetime.date.today().day} {datetime.date.today():%B %Y}"
    text = open(CHANGELOG, encoding="utf-8").read()
    crlf = "\r\n" in text
    text = text.replace("\r\n", "\n")
    if re.search(rf"^## {re.escape(a.version)} \((?!unreleased)", text, re.M):
        print(f"CHANGELOG.md has a released {a.version} section already"); return 1
    new = section(a.version, date, a.intro, frags)
    old = re.search(rf"^## {re.escape(a.version)} \(unreleased\)\n(.*?)(?=^## |\Z)", text, re.M | re.S)
    if old:
        # A section written by hand before fragments: keep it and add to it.
        kept = old.group(1).rstrip("\n")
        added = "".join("\n" + f["body"] for f in frags if f["kind"] != "internal")
        text = text[:old.start()] + f"## {a.version} ({date})\n{kept}\n{added}\n\n" + text[old.end():]
    else:
        first = re.search(r"^## ", text, re.M)
        at = first.start() if first else len(text)
        text = text[:at] + new + "\n" + text[at:]
    if a.dry_run:
        print(new); print(notes(a.version, frags)); return 0
    open(CHANGELOG, "w", encoding="utf-8", newline="\n").write(text.replace("\n", "\r\n") if crlf else text)
    for f in frags:
        p = os.path.join(CHANGES, f["name"])
        r = subprocess.run(["git", "-C", ROOT, "rm", "-q", "--", os.path.relpath(p, ROOT)], capture_output=True)
        if r.returncode and os.path.exists(p):
            os.remove(p)
    print(f"CHANGELOG.md: {a.version} ({date}) with {sum(f['kind'] != 'internal' for f in frags)} entries; "
          f"{len(frags)} fragments removed (git rm). Review, then commit.")
    print(notes(a.version, frags))
    return 0


def main():
    ap = argparse.ArgumentParser(description=__doc__, formatter_class=argparse.RawDescriptionHelpFormatter)
    sub = ap.add_subparsers(dest="cmd", required=True)
    p = sub.add_parser("new"); p.add_argument("name"); p.set_defaults(fn=cmd_new)
    p = sub.add_parser("check"); p.set_defaults(fn=cmd_check)
    p = sub.add_parser("preview"); p.add_argument("version", nargs="?"); p.add_argument("--intro", default="")
    p.set_defaults(fn=cmd_preview)
    p = sub.add_parser("release"); p.add_argument("version"); p.add_argument("--date"); p.add_argument("--intro", default="")
    p.add_argument("--dry-run", action="store_true"); p.set_defaults(fn=cmd_release)
    a = ap.parse_args()
    return a.fn(a)


if __name__ == "__main__":
    sys.exit(main())
