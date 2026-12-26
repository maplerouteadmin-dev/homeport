#!/usr/bin/env python3
"""Stages a private release onto the public snapshot repository, then scans
what would become public (audit X6).

    python tools/release/mkpub.py --private REPO --new REV --old REV --public REPO

--old is the private revision whose tree equals the public repository's
HEAD (the previous release's private tag); --new is the release to publish.
Only the public repository's index is changed (run `git checkout -- .`
there afterwards to update its working files). The public files keep their
own line endings. Then tools/release/privacy_scan.py runs on the staged diff
and the staged file names: exit 1 when it finds anything, and nothing may be
committed or pushed until the hits are understood.

Nothing is committed or pushed here.
"""
import argparse
import difflib
import os
import subprocess
import sys

HERE = os.path.dirname(os.path.abspath(__file__))


def g(repo, *a, inp=None):
    return subprocess.run(["git", "-C", repo, *a], input=inp, capture_output=True, check=True).stdout


def split(b): return b.splitlines(keepends=True)
def body(l): return l.rstrip(b"\r\n")
def end(l): return l[len(body(l)):]


def stage(P, Q, OLD, NEW):
    st = g(P, "diff", "--name-status", "--no-renames", OLD, NEW).decode().splitlines()
    for line in st:
        s, f = line.split("\t", 1)
        if s == "A":
            data = g(P, "cat-file", "blob", f"{NEW}:{f}")
        elif s == "D":
            g(Q, "rm", "--cached", "-q", "--", f); print("D", f); continue
        else:
            pub = split(g(Q, "cat-file", "blob", f"HEAD:{f}"))
            old = split(g(P, "cat-file", "blob", f"{OLD}:{f}"))
            new = split(g(P, "cat-file", "blob", f"{NEW}:{f}"))
            assert [body(x) for x in pub] == [body(x) for x in old], ("public file differs from --old", f)
            ends = {end(x) for x in pub if end(x)}
            uni = ends.pop() if len(ends) == 1 else None
            out = []
            sm = difflib.SequenceMatcher(None, [body(x) for x in old], [body(x) for x in new], autojunk=False)
            for op, i1, i2, j1, j2 in sm.get_opcodes():
                if op == "equal":
                    out += pub[i1:i2]
                else:
                    for x in new[j1:j2]:
                        out.append(body(x) + (uni if (uni and end(x)) else end(x)))
            if out and new and end(new[-1]) == b"":
                out[-1] = body(out[-1])
            elif out and new and end(out[-1]) == b"":
                out[-1] = out[-1] + (uni or end(new[-1]))
            data = b"".join(out)
            assert [body(x) for x in split(data)] == [body(x) for x in new], ("rebuild mismatch", f)
        h = g(Q, "hash-object", "-w", "--no-filters", "--stdin", inp=data).decode().strip()
        mode = "100755" if g(P, "ls-tree", NEW, "--", f).decode().split()[0] == "100755" else "100644"
        g(Q, "update-index", "--add", "--cacheinfo", f"{mode},{h},{f}")
        print(s, f)


def main():
    ap = argparse.ArgumentParser(description=__doc__, formatter_class=argparse.RawDescriptionHelpFormatter)
    ap.add_argument("--private", required=True)
    ap.add_argument("--new", required=True)
    ap.add_argument("--old", required=True)
    ap.add_argument("--public", required=True)
    ap.add_argument("--no-scan", action="store_true", help="stage only (the scan must still run before publishing)")
    a = ap.parse_args()
    if g(a.public, "status", "--porcelain", "--untracked-files=no").strip():
        print("the public repository has changes already: start from a clean HEAD"); return 2
    stage(a.private, a.public, a.old, a.new)
    if a.no_scan:
        print("STAGED, NOT SCANNED"); return 0
    r = subprocess.run([sys.executable, os.path.join(HERE, "privacy_scan.py"), "--git", a.public, "--cached"])
    return r.returncode


if __name__ == "__main__":
    sys.exit(main())
