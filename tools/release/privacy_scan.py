#!/usr/bin/env python3
r"""Personal-data scan for release packages and the public snapshot (audit X6).

    python tools/release/privacy_scan.py PACKAGE_OR_DIR...      zip, tar(.gz), folder or file
    python tools/release/privacy_scan.py --git REPO [--range A..B] [--cached]
                                         the public snapshot: its staged diff
                                         (--cached) or the commits in a range,
                                         with their messages, names and emails

Exit 0: no hits. Exit 1: hits (each printed with its pattern and some text
around it). Exit 2: the scan could not run (e.g. no private pattern file).

Two kinds of patterns:
- Classes built in here, with nothing personal in them: home folders on
  Windows, Linux and macOS, WSL drive mounts, private and VPN address ranges,
  tailnet names, Discord webhooks, private keys, e-mail addresses.
- This computer's own words (names, handles, machine names, its folders,
  addresses, temp-folder names) from a local file that is never committed:
  tools/release/private-patterns.txt (in .gitignore), or the file named by
  HOMEPORT_PRIVATE_PATTERNS. One per line; `re:` starts a regular
  expression, anything else is a literal; `#` starts a comment. Case is
  ignored. See private-patterns.example.

Known harmless hits are listed in tools/release/privacy-allow.txt (committed,
generic: third-party authors' addresses inside libraries, .NET assembly
versions that look like addresses) and privacy-allow.local.txt (untracked:
this computer's strings that are public on purpose, e.g. a public server's
address). A line there is a regular expression; a hit is allowed when the
expression is found in the text around it, overlapping the hit (case
ignored). Make entries specific: `Version=10\.0\.0\.0`, not `10\.`.

Binaries are read as text runs (ASCII/UTF-8 and UTF-16LE, like `strings`),
so paths stored in Windows programs as wide strings are found too. Tar
members' owner names are checked too.
"""
import argparse
import io
import os
import re
import subprocess
import sys
import tarfile
import zipfile

HERE = os.path.dirname(os.path.abspath(__file__))

BUILTIN = [
    ("windows home folder", r"[A-Za-z]:[\\/]+(?:Users|Documents and Settings)[\\/]+(?!Public\b|Default\b|All Users\b|runneradmin\b|<)[^\\/\s\"'<>|:*?]{1,64}"),
    ("linux home folder", r"/home/(?!deck\b|runner\b|user\b|<|\$|\{)[a-z_][a-z0-9_.-]{0,31}/"),
    ("macos home folder", r"/Users/(?!Shared\b|runner\b|<|\$|\{)[A-Za-z0-9_.-]{1,64}/"),
    ("root's home folder", r"(?<![\w.])/root/[A-Za-z0-9_.-]"),
    ("wsl drive mount", r"(?<![\w.])/mnt/[a-z]/[A-Za-z0-9_.-]"),
    ("private address 10/8", r"(?<![\d.])10\.\d{1,3}\.\d{1,3}\.\d{1,3}(?![\d.])"),
    ("private address 192.168/16", r"(?<![\d.])192\.168\.\d{1,3}\.\d{1,3}(?![\d.])"),
    ("private address 172.16/12", r"(?<![\d.])172\.(?:1[6-9]|2\d|3[01])\.\d{1,3}\.\d{1,3}(?![\d.])"),
    ("vpn address 100.64/10", r"(?<![\d.])100\.(?:6[4-9]|[7-9]\d|1[01]\d|12[0-7])\.\d{1,3}\.\d{1,3}(?![\d.])"),
    ("tailnet name", r"[a-z0-9-]+\.(?:tail[0-9a-f]{4,}|[a-z0-9-]+)\.ts\.net"),
    ("discord webhook", r"discord(?:app)?\.com/api/webhooks/\d+/[\w-]+"),
    ("private key", r"-----BEGIN (?:[A-Z]+ )?PRIVATE KEY-----"),
    ("e-mail address", r"[A-Za-z0-9._%+-]{1,64}@[A-Za-z0-9-]{1,63}(?:\.[A-Za-z0-9-]{1,63})*\.[A-Za-z]{2,12}\b"),
]


def load_private(path):
    pats = []
    for n, line in enumerate(open(path, encoding="utf-8"), 1):
        line = line.split("#", 1)[0].strip() if not line.lstrip().startswith("re:") else line.strip()
        if not line:
            continue
        if line.startswith("re:"):
            pats.append((f"private pattern {n}", line[3:].strip()))
        else:
            pats.append((f"private pattern {n}", re.escape(line)))
    return pats


def load_allow(path):
    if not os.path.exists(path):
        return []
    out = []
    for line in open(path, encoding="utf-8"):
        line = line.rstrip("\n")
        if line.strip() and not line.lstrip().startswith("#"):
            out.append(re.compile(line.strip(), re.I))
    return out


ASCII_RUN = re.compile(rb"[\x20-\x7e\t]{4,}")
WIDE_RUN = re.compile(rb"(?:[\x20-\x7e]\x00){4,}")


def text_runs(data):
    """Yields (offset, text) runs of printable text, narrow and UTF-16LE."""
    try:
        s = data.decode("utf-8")
        if "\x00" not in s:
            yield 0, s
            return
    except UnicodeDecodeError:
        pass
    for m in ASCII_RUN.finditer(data):
        yield m.start(), m.group().decode("ascii")
    for m in WIDE_RUN.finditer(data):
        yield m.start(), m.group().decode("utf-16-le")


class Scanner:
    def __init__(self, patterns, allow):
        self.patterns = [(name, re.compile(p, re.I)) for name, p in patterns]
        self.allow = allow
        self.hits = 0
        self.allowed = 0
        self.items = 0

    def is_allowed(self, text, a, b):
        """An allow pattern found in the text around the hit, overlapping it."""
        lo = max(0, a - 80)
        window = text[lo:b + 80]
        for rx in self.allow:
            for m in rx.finditer(window):
                if m.start() + lo < b and m.end() + lo > a:
                    return True
        return False

    def scan(self, where, data):
        self.items += 1
        found = {}
        for off, text in text_runs(data):
            for name, rx in self.patterns:
                for m in rx.finditer(text):
                    hit = m.group()
                    if self.is_allowed(text, m.start(), m.end()):
                        self.allowed += 1
                        continue
                    key = (name, hit.lower())
                    if key in found:
                        found[key][1] += 1
                        continue
                    ctx = text[max(0, m.start() - 40):m.end() + 40].replace("\n", " ")
                    found[key] = [ctx, 1]
        for (name, hit), (ctx, count) in found.items():
            self.hits += count
            print(f"HIT {where}: [{name}] x{count}: ...{ctx}...")

    def scan_path(self, path):
        low = path.lower()
        if os.path.isdir(path):
            for dp, dn, fn in os.walk(path):
                for f in fn:
                    p = os.path.join(dp, f)
                    self.scan(os.path.relpath(p, path), open(p, "rb").read())
        elif low.endswith(".zip"):
            z = zipfile.ZipFile(path)
            for i in z.infolist():
                self.scan(f"{os.path.basename(path)}:{i.filename}", i.filename.encode())
                if not i.is_dir():
                    self.scan(f"{os.path.basename(path)}:{i.filename}", z.read(i))
        elif re.search(r"\.(tar|tar\.gz|tgz|tar\.xz)$", low):
            t = tarfile.open(path)
            for m in t.getmembers():
                where = f"{os.path.basename(path)}:{m.name}"
                self.scan(where + " (name and owner)", f"{m.name} {m.uname} {m.gname}".encode())
                if m.isfile():
                    self.scan(where, t.extractfile(m).read())
        else:
            self.scan(os.path.basename(path), open(path, "rb").read())


def git_text(repo, *a):
    return subprocess.run(["git", "-C", repo, *a], capture_output=True, check=True).stdout


def scan_git(sc, repo, rng, cached):
    if cached:
        diff = git_text(repo, "diff", "--cached", "--no-color", "-U0", "--no-ext-diff", "--binary")
        sc.scan("staged diff", added_lines(diff))
        names = git_text(repo, "diff", "--cached", "--name-only")
        sc.scan("staged file names", names)
    if rng:
        sc.scan(f"commits {rng} (names, emails, messages)",
                git_text(repo, "log", "--format=%an <%ae>%n%cn <%ce>%n%B", rng))
        diff = git_text(repo, "diff", "--no-color", "-U0", "--no-ext-diff", rng.replace("...", ".."))
        sc.scan(f"diff {rng}", added_lines(diff))


def added_lines(diff):
    out = []
    for line in diff.split(b"\n"):
        if line.startswith(b"+") and not line.startswith(b"+++"):
            out.append(line[1:])
        elif line.startswith(b"+++ ") or line.startswith(b"rename to ") or line.startswith(b"diff --git"):
            out.append(line)
    return b"\n".join(out)


def main():
    ap = argparse.ArgumentParser(description=__doc__, formatter_class=argparse.RawDescriptionHelpFormatter)
    ap.add_argument("paths", nargs="*")
    ap.add_argument("--git", metavar="REPO")
    ap.add_argument("--range")
    ap.add_argument("--cached", action="store_true")
    ap.add_argument("--patterns", default=os.environ.get("HOMEPORT_PRIVATE_PATTERNS", os.path.join(HERE, "private-patterns.txt")))
    ap.add_argument("--allow", default=os.path.join(HERE, "privacy-allow.txt"))
    ap.add_argument("--builtin-only", action="store_true", help="no private pattern file (only for tests)")
    a = ap.parse_args()
    pats = list(BUILTIN)
    if not a.builtin_only:
        if not os.path.exists(a.patterns):
            print(f"NOT RUN: no private pattern file {a.patterns} (copy private-patterns.example and fill it in)")
            return 2
        priv = load_private(a.patterns)
        if not priv:
            print(f"NOT RUN: {a.patterns} has no patterns")
            return 2
        pats += priv
        print(f"{len(BUILTIN)} built-in pattern classes, {len(priv)} private patterns")
    local_allow = os.path.splitext(a.allow)[0] + ".local.txt"
    sc = Scanner(pats, load_allow(a.allow) + load_allow(local_allow))
    for p in a.paths:
        sc.scan_path(p)
    if a.git:
        if not (a.range or a.cached):
            print("--git needs --range and/or --cached"); return 2
        scan_git(sc, a.git, a.range, a.cached)
    if not sc.items:
        print("nothing scanned"); return 2
    print(f"privacy scan: {sc.items} items, {sc.hits} hits, {sc.allowed} allowed by {os.path.basename(a.allow)}")
    print("PRIVACY SCAN " + ("CLEAN" if sc.hits == 0 else "FAILED"))
    return 0 if sc.hits == 0 else 1


if __name__ == "__main__":
    sys.exit(main())
