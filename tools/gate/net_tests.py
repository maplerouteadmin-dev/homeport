#!/usr/bin/env python3
"""Lists the tests that open network ports (T3), by reading the Rust sources.

A test opens a port when its body, or a function it calls (followed by name
through the whole workspace), binds a socket: `TcpListener::bind`,
`UdpSocket::bind` or `.listen(`. On Windows every such bind can bring up a
firewall question on the user's screen, so tools/gate.sh skips these tests on
Windows and runs them in WSL (`tools/gate.sh --net`).

Prints one libtest path per line (`module::tests::name`), sorted. Names are
matched exactly by the gate (`--skip <name> --exact`). A test can also be
listed by hand in tools/gate/net-tests.extra (one path per line) when the
scan misses it.

    python tools/gate/net_tests.py [--why]     (--why: also print the chain)
"""
import os
import re
import sys

ROOT = os.path.normpath(os.path.join(os.path.dirname(os.path.abspath(__file__)), "..", ".."))
MARKERS = ("TcpListener::bind", "UdpSocket::bind", ".listen(")
# Names too common to follow through the workspace (a match would mark
# half the tests): a bind behind one of these must be listed in the extra file.
COMMON = {"new", "run", "start", "default", "from", "build", "open", "init", "get", "set", "main",
          "spawn", "with", "load", "read", "write", "send", "recv", "connect", "stop", "drop", "clone"}


def strip(src):
    """Blanks comments, string and char literals (keeping newlines and length)."""
    out = []
    i, n = 0, len(src)
    while i < n:
        c = src[i]
        if src.startswith("//", i):
            j = src.find("\n", i)
            j = n if j < 0 else j
            out.append(" " * (j - i)); i = j
        elif src.startswith("/*", i):
            depth, j = 1, i + 2
            while j < n and depth:
                if src.startswith("/*", j): depth += 1; j += 2
                elif src.startswith("*/", j): depth -= 1; j += 2
                else: j += 1
            out.append(re.sub(r"[^\n]", " ", src[i:j])); i = j
        elif re.match(r'b?r#*"', src[i:i + 12]) and (i == 0 or not (src[i - 1].isalnum() or src[i - 1] == "_")):
            m = re.match(r'(b?r)(#*)"', src[i:])
            end = '"' + m.group(2)
            j = src.find(end, i + len(m.group(0)))
            j = n if j < 0 else j + len(end)
            out.append('""' + re.sub(r"[^\n]", " ", src[i + 2:j])); i = j
        elif c == '"':
            j = i + 1
            while j < n and src[j] != '"':
                j += 2 if src[j] == "\\" else 1
            j += 1
            # Keep the text of strings: markers like ".listen(" never sit in
            # strings, but braces do, so blank only those.
            out.append(src[i:j].replace("{", " ").replace("}", " ")); i = j
        elif c == "'":
            m = re.match(r"'(\\.[^']*|[^\\'])'", src[i:])
            if m:
                out.append(" " * len(m.group(0))); i += len(m.group(0))
            else:
                out.append(c); i += 1
        else:
            out.append(c); i += 1
    return "".join(out)


FN_RE = re.compile(r"\bfn\s+([A-Za-z_][A-Za-z0-9_]*)")
MOD_RE = re.compile(r"\bmod\s+([A-Za-z_][A-Za-z0-9_]*)\s*\{")
WIDE = re.compile(r"serve|server|listen|lobby|relay|socket|udp|tcp|http|loopback", re.I)
CALL_RE = re.compile(r"\b([A-Za-z_][A-Za-z0-9_]*)\s*(?:::<[^>]*>)?\s*\(")


def matching_brace(s, i):
    depth = 0
    for j in range(i, len(s)):
        if s[j] == "{": depth += 1
        elif s[j] == "}":
            depth -= 1
            if depth == 0: return j
    return len(s) - 1


def module_path(rel):
    """crates/<c>/src/a/b.rs -> a::b ; tests/x.rs -> '' (its own binary)."""
    parts = rel.replace("\\", "/").split("/")
    if "src" in parts:
        p = parts[parts.index("src") + 1:]
        if p[-1] in ("lib.rs", "main.rs"): p = p[:-1]
        elif p[-1] == "mod.rs": p = p[:-1]
        else: p[-1] = p[-1][:-3]
        if p and p[0] == "bin": p = p[2:]
        return "::".join(p)
    return ""


def scan_file(path, rel, fns):
    src = strip(open(path, encoding="utf-8", errors="replace").read())
    base = module_path(rel)
    # Module scopes: (start, end, name).
    scopes = []
    for m in MOD_RE.finditer(src):
        b = m.end() - 1
        scopes.append((b, matching_brace(src, b), m.group(1)))
    for m in FN_RE.finditer(src):
        name = m.group(1)
        b = src.find("{", m.end())
        semi = src.find(";", m.end())
        if b < 0 or (0 <= semi < b): continue  # declaration without body
        e = matching_brace(src, b)
        body = src[b:e]
        head = src[max(0, m.start() - 300):m.start()]
        is_test = bool(re.search(r"#\[(tokio::)?test\]\s*(#\[[^\]]*\]\s*)*(pub\s+)?(async\s+)?$", head))
        mods = [s[2] for s in scopes if s[0] < m.start() < s[1]]
        path_ = "::".join([x for x in [base] + mods if x] + [name])
        fns.append({
            "name": name, "path": path_, "test": is_test, "file": rel,
            "direct": any(k in body for k in MARKERS),
            "calls": set(CALL_RE.findall(body)) - {name},
        })


def scan():
    fns = []
    for top in ("crates", "tests"):
        for dp, dn, fn in os.walk(os.path.join(ROOT, top)):
            dn[:] = [d for d in dn if d not in ("target", "build", "fixtures", "homebrew")]
            for f in fn:
                if f.endswith(".rs"):
                    p = os.path.join(dp, f)
                    scan_file(p, os.path.relpath(p, ROOT), fns)
    # Functions that bind, followed by name: inside the same file, and across
    # the workspace only for names that say what they do (serve, listen ...),
    # because short common names (replace, ok, play) would mark everything.
    binders = {}  # (file, name) -> reason ; ("*", name) for workspace-wide
    def key_for(f):
        return ("*" if WIDE.search(f["name"]) else f["file"], f["name"])
    def lookup(file, c):
        return binders.get((file, c)) or binders.get(("*", c))
    for f in fns:
        if f["direct"] and f["name"] not in COMMON:
            binders.setdefault(key_for(f), f"{f['file']}: {f['path']} binds")
    changed = True
    while changed:
        changed = False
        for f in fns:
            if f["test"] or f["name"] in COMMON or key_for(f) in binders: continue
            hit = next((c for c in sorted(f["calls"]) if lookup(f["file"], c)), None)
            if hit:
                binders[key_for(f)] = f"{f['path']} -> {hit}"; changed = True
    out = {}
    for f in fns:
        if not f["test"]: continue
        if f["direct"]:
            out[f["path"]] = f"{f['file']}: binds in the test"
        else:
            hit = next((c for c in sorted(f["calls"]) if lookup(f["file"], c)), None)
            if hit: out[f["path"]] = f"{f['file']}: calls {hit} ({lookup(f['file'], hit)})"
    extra = os.path.join(ROOT, "tools", "gate", "net-tests.extra")
    if os.path.exists(extra):
        for line in open(extra, encoding="utf-8"):
            line = line.split("#")[0].strip()
            if line: out.setdefault(line, "listed in tools/gate/net-tests.extra")
    return out


def crate_of(rel):
    parts = rel.replace("\\", "/").split("/")
    return parts[1] if len(parts) > 2 and parts[0] == "crates" else ""


def scan_with_crates():
    """{(crate, test path): why}: the crate from the file the test is in."""
    out = {}
    for path, why in scan().items():
        rel = why.split(":", 1)[0]
        out[(crate_of(rel) if rel.startswith("crates") else "?", path)] = why
    return out


if __name__ == "__main__":
    res = scan()
    for k in sorted(res):
        print(f"{k}\t{res[k]}" if "--why" in sys.argv else k)
